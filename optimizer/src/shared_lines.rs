//! One answer for everyone who asks the same thing about the streaming line.
//!
//! A matchup's line depends on nothing but its part of the request (`LineRequest::part`): its days,
//! its adds, the lineup's slots, and what the engine expects of your players and the free agents on
//! those days. So two asks with equal parts have the same answer, whoever asks and whenever: one that
//! comes while the first is being solved waits for that answer, and a later one takes it as it is.
//! Nothing here can go stale. A new price, a player added, dropped or locked, or a new day is another
//! part, which is solved. The parts are compared whole, never by a hash.
//!
//! It is kept by matchup, not by window, so "this week" is answered by the "next 4" that held it.
//!
//! A solve belongs to no ask: when the one that started it hangs up (the backend waits 20 seconds), it
//! goes on for the others and for the next try. No more than `KEPT` go on that way: past it, an ask's
//! solve is its own and ends with it. A failure is told to those who waited for it and
//! forgotten, and so is a line whose solves ran out of time, which another try could better.

use std::collections::VecDeque;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::watch;

use crate::server::Failure;
use crate::stream_line::{LineRequest, MatchupLine};

/// The matchups remembered, the latest asked for: some 30 KB each, so 2 MB in all.
const KEPT: usize = 64;

/// A matchup's line, the plans it took and whether every one of them was solved to the end.
#[derive(Clone, Debug)]
pub(crate) struct Solved {
    pub line: MatchupLine,
    pub solves: usize,
    pub proven: bool,
}

type Answer = Result<Solved, Failure>;

struct Asked {
    part: Arc<LineRequest>,
    /// Nothing until it is solved.
    answer: watch::Receiver<Option<Answer>>,
}

/// The matchups asked for lately, oldest first, solved or being solved.
#[derive(Clone, Default)]
pub struct SharedLines(Arc<Mutex<VecDeque<Asked>>>);

impl SharedLines {
    fn asked(&self) -> MutexGuard<'_, VecDeque<Asked>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// How many matchups are remembered.
    pub fn kept(&self) -> usize {
        self.asked().len()
    }

    /// The line of `part` (a request of one matchup), worked out by `work` unless the same part was
    /// asked before; and whether it was.
    pub(crate) async fn answer<W, F>(&self, part: LineRequest, work: W) -> (Answer, bool)
    where
        W: FnOnce(Arc<LineRequest>) -> F,
        F: Future<Output = Answer> + Send + 'static,
    {
        let (mut answer, shared) = match self.find(part, work) {
            Found::Alone(work) => return (work.await, false),
            Found::Asked { answer, shared } => (answer, shared),
        };
        let told = answer.wait_for(Option::is_some).await.ok().and_then(|told| told.clone());
        (told.unwrap_or_else(|| Err(Failure::Failed("the line's solve ended without an answer".into()))), shared)
    }

    /// The part among those asked for, its solve started if it wasn't there.
    fn find<W, F>(&self, part: LineRequest, work: W) -> Found<F>
    where
        W: FnOnce(Arc<LineRequest>) -> F,
        F: Future<Output = Answer> + Send + 'static,
    {
        let mut asked = self.asked();
        if let Some(known) = asked.iter().position(|a| *a.part == part).and_then(|at| asked.remove(at)) {
            let answer = known.answer.clone();
            asked.push_back(known);
            return Found::Asked { answer, shared: true };
        }
        let part = Arc::new(part);
        if asked.len() >= KEPT {
            // one still being solved is never let go: the next to ask for it would solve it again beside it
            match asked.iter().position(|a| a.answer.borrow().is_some()) {
                Some(oldest) => asked.remove(oldest),
                None => return Found::Alone(work(part)),
            };
        }
        let (tell, answer) = watch::channel(None);
        asked.push_back(Asked { part: part.clone(), answer: answer.clone() });
        let mut forget = Forget { lines: self.clone(), part: part.clone(), keep: false };
        let work = work(part);
        tokio::spawn(async move {
            let answer = work.await;
            forget.keep = matches!(&answer, Ok(solved) if solved.proven);
            // forgotten before it is told, so an ask that comes after a failure tries again
            drop(forget);
            tell.send_replace(Some(answer));
        });
        Found::Asked { answer, shared: false }
    }
}

enum Found<F> {
    /// Solved, or being solved, for whoever asks; `shared` when another ask had started it.
    Asked { answer: watch::Receiver<Option<Answer>>, shared: bool },
    /// As many being solved as are remembered: this ask's to work out, and dropped with it.
    Alone(F),
}

/// Forgets a part when its solve ends without an answer worth keeping, a panic's included.
struct Forget {
    lines: SharedLines,
    part: Arc<LineRequest>,
    keep: bool,
}

impl Drop for Forget {
    fn drop(&mut self) {
        if !self.keep {
            self.lines.asked().retain(|a| !Arc::ptr_eq(&a.part, &self.part));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use serde_json::json;
    use tokio::sync::Semaphore;

    use super::*;

    /// A matchup of one day, told from another by its one player's points.
    fn part(points: f64) -> LineRequest {
        serde_json::from_value(json!({
            "days": [100],
            "players": [{"player_id": 1, "per_game": 30.0, "eligible": [11], "values": [points]}],
            "free_agents": [],
            "matchups": [{"start": 0, "end": 1, "adds": 1}],
            "slot_counts": [[11, 1]],
        }))
        .unwrap()
    }

    fn solved(proven: bool) -> Answer {
        let line = serde_json::from_value(json!({
            "days": 1, "adds": 1, "base": 30.0, "lanes": [], "worth_running": 0, "line": null, "line_low": null,
            "games": 0.0, "low_games": 0.0, "streamed": [], "worth": [[1, 30.0]],
        }))
        .unwrap();
        Ok(Solved { line, solves: 7, proven })
    }

    /// Solves that wait for `go`, counted as they start.
    struct Solver {
        started: AtomicUsize,
        go: Semaphore,
    }

    impl Solver {
        fn new(go: usize) -> Arc<Self> {
            Arc::new(Solver { started: AtomicUsize::new(0), go: Semaphore::new(go) })
        }

        fn started(&self) -> usize {
            self.started.load(Ordering::SeqCst)
        }

        async fn ask(self: Arc<Self>, lines: SharedLines, points: f64, answer: Answer) -> (Answer, bool) {
            lines
                .answer(part(points), move |_| async move {
                    self.started.fetch_add(1, Ordering::SeqCst);
                    self.go.acquire().await.unwrap().forget();
                    answer
                })
                .await
        }
    }

    #[tokio::test]
    async fn the_same_matchup_asked_at_once_is_solved_once() {
        let (lines, solver) = (SharedLines::default(), Solver::new(0));
        let asks: Vec<_> =
            (0..5).map(|_| tokio::spawn(solver.clone().ask(lines.clone(), 30.0, solved(true)))).collect();
        while solver.started() == 0 {
            tokio::task::yield_now().await;
        }
        solver.go.add_permits(5);
        let mut shared = 0;
        for ask in asks {
            let (answer, was_shared) = ask.await.unwrap();
            assert_eq!(answer.unwrap().solves, 7);
            shared += usize::from(was_shared);
        }
        assert_eq!((solver.started(), shared), (1, 4));
        // and it is still known once it is solved
        assert!(solver.clone().ask(lines, 30.0, solved(true)).await.1);
        assert_eq!(solver.started(), 1);
    }

    #[tokio::test]
    async fn another_price_is_another_matchup() {
        let (lines, solver) = (SharedLines::default(), Solver::new(9));
        assert!(!solver.clone().ask(lines.clone(), 30.0, solved(true)).await.1);
        assert!(!solver.clone().ask(lines, 30.0 + 1e-9, solved(true)).await.1);
        assert_eq!(solver.started(), 2);
    }

    #[tokio::test]
    async fn a_solve_outlives_the_ask_that_started_it() {
        let (lines, solver) = (SharedLines::default(), Solver::new(0));
        let first = tokio::spawn(solver.clone().ask(lines.clone(), 30.0, solved(true)));
        while solver.started() == 0 {
            tokio::task::yield_now().await;
        }
        first.abort();
        assert!(first.await.unwrap_err().is_cancelled());
        solver.go.add_permits(1);
        let (answer, shared) = solver.clone().ask(lines, 30.0, solved(true)).await;
        assert!(answer.is_ok() && shared);
        assert_eq!(solver.started(), 1);
    }

    #[tokio::test]
    async fn a_failure_and_an_unproven_line_are_not_kept() {
        let (lines, solver) = (SharedLines::default(), Solver::new(9));
        let failed = Err(Failure::Failed("out of luck".into()));
        assert!(solver.clone().ask(lines.clone(), 30.0, failed).await.0.is_err());
        assert!(solver.clone().ask(lines.clone(), 30.0, solved(false)).await.0.is_ok());
        assert!(!solver.clone().ask(lines, 30.0, solved(true)).await.1);
        assert_eq!(solver.started(), 3);
    }

    #[tokio::test]
    async fn a_panic_is_a_failure_and_is_forgotten() {
        let lines = SharedLines::default();
        let (answer, _) = lines.answer(part(30.0), |_| async { panic!("the solver broke") }).await;
        assert!(matches!(answer, Err(Failure::Failed(_))));
        assert_eq!(lines.kept(), 0);
    }

    #[tokio::test]
    async fn the_latest_asked_for_are_the_ones_kept() {
        let (lines, solver) = (SharedLines::default(), Solver::new(1000));
        for points in 0..KEPT {
            solver.clone().ask(lines.clone(), points as f64, solved(true)).await.0.unwrap();
        }
        assert!(solver.clone().ask(lines.clone(), 0.0, solved(true)).await.1);
        // one more than are kept: the oldest goes, which is no longer the first
        assert!(!solver.clone().ask(lines.clone(), 1000.0, solved(true)).await.1);
        assert_eq!(lines.kept(), KEPT);
        assert!(solver.clone().ask(lines.clone(), 0.0, solved(true)).await.1);
        assert!(!solver.clone().ask(lines, 1.0, solved(true)).await.1);
    }

    #[tokio::test]
    async fn one_being_solved_is_never_let_go_for_another() {
        let (lines, solver) = (SharedLines::default(), Solver::new(0));
        let asks: Vec<_> = (0..KEPT)
            .map(|points| tokio::spawn(solver.clone().ask(lines.clone(), points as f64, solved(true))))
            .collect();
        while solver.started() < KEPT {
            tokio::task::yield_now().await;
        }
        // one more is solved for its own ask, and ends with it
        let own = tokio::spawn(solver.clone().ask(lines.clone(), 1000.0, solved(true)));
        while solver.started() < KEPT + 1 {
            tokio::task::yield_now().await;
        }
        assert_eq!(lines.kept(), KEPT);
        own.abort();
        assert!(own.await.unwrap_err().is_cancelled());
        // the first is still there to be shared
        let again = tokio::spawn(solver.clone().ask(lines.clone(), 0.0, solved(true)));
        solver.go.add_permits(KEPT);
        assert!(again.await.unwrap().1);
        for ask in asks {
            assert!(ask.await.unwrap().0.is_ok());
        }
        assert_eq!(solver.started(), KEPT + 1);
        // with some solved, a new one takes the oldest one's place
        solver.go.add_permits(1);
        assert!(!solver.clone().ask(lines.clone(), 1000.0, solved(true)).await.1);
        assert_eq!(lines.kept(), KEPT);
    }
}
