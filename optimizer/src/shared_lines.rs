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
//! goes on for the others and for the next try. No more than `KEPT` go on that way: a solve started past
//! that is shared too, but ends when nobody waits for it and isn't remembered. A failure is told to those who waited for it and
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

/// Where a part's answer is told, nothing until it is solved. Those who wait for it are its receivers.
type Told = Arc<watch::Sender<Option<Answer>>>;

struct Asked {
    part: Arc<LineRequest>,
    told: Told,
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
        let (mut answer, shared) = self.ask(part, work);
        let told = answer.wait_for(Option::is_some).await.ok().and_then(|told| told.clone());
        (told.unwrap_or_else(|| Err(Failure::Failed("the line's solve ended without an answer".into()))), shared)
    }

    /// Where the part's answer will be told, its solve started if nobody had asked for it.
    fn ask<W, F>(&self, part: LineRequest, work: W) -> (watch::Receiver<Option<Answer>>, bool)
    where
        W: FnOnce(Arc<LineRequest>) -> F,
        F: Future<Output = Answer> + Send + 'static,
    {
        let mut asked = self.asked();
        if let Some(known) = asked.iter().position(|a| *a.part == part).and_then(|at| asked.remove(at)) {
            let answer = known.told.subscribe();
            asked.push_back(known);
            return (answer, true);
        }
        // the oldest makes room, but never one still being solved: the next to ask would solve it again
        if asked.len() >= KEPT {
            if let Some(oldest) = asked.iter().position(|a| a.told.borrow().is_some()) {
                asked.remove(oldest);
            }
        }
        let crowded = asked.len() >= KEPT;
        let part = Arc::new(part);
        let told = Told::new(watch::Sender::new(None));
        let answer = told.subscribe();
        asked.push_back(Asked { part: part.clone(), told: told.clone() });
        let mut forget = Forget { lines: self.clone(), part: part.clone(), keep: false };
        let work = work(part);
        tokio::spawn(async move {
            let answer = tokio::select! {
                answer = work => answer,
                () = forget.once_nobody_waits(&told), if crowded => return,
            };
            forget.keep = !crowded && matches!(&answer, Ok(solved) if solved.proven);
            // forgotten before it is told, so an ask that comes after a failure tries again
            drop(forget);
            told.send_replace(Some(answer));
        });
        (answer, false)
    }
}

/// Forgets a part when its solve ends without an answer worth keeping, a panic's included.
struct Forget {
    lines: SharedLines,
    part: Arc<LineRequest>,
    keep: bool,
}

impl Forget {
    /// Forgets the part as soon as nobody waits for its answer.
    async fn once_nobody_waits(&self, told: &Told) {
        loop {
            told.closed().await;
            // looked at again under the lock, where an ask that just came is already counted
            let mut asked = self.lines.asked();
            if told.receiver_count() == 0 {
                asked.retain(|a| !Arc::ptr_eq(&a.part, &self.part));
                return;
            }
        }
    }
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
    async fn past_what_is_kept_a_solve_is_shared_but_ends_with_those_who_wait() {
        let (lines, solver) = (SharedLines::default(), Solver::new(0));
        let ask = |points: usize| tokio::spawn(solver.clone().ask(lines.clone(), points as f64, solved(true)));
        let started = |count: usize| {
            let solver = solver.clone();
            async move {
                while solver.started() < count {
                    tokio::task::yield_now().await;
                }
            }
        };
        let first: Vec<_> = (0..KEPT).map(ask).collect();
        started(KEPT).await;

        // one more than are kept, all still being solved: asked twice it is solved once
        let (one, two) = (ask(1000), ask(1000));
        started(KEPT + 1).await;
        while lines.asked().back().unwrap().told.receiver_count() < 2 {
            tokio::task::yield_now().await;
        }
        // it outlives one of them, and ends with the last
        one.abort();
        assert!(one.await.unwrap_err().is_cancelled());
        assert_eq!(lines.kept(), KEPT + 1);
        two.abort();
        while lines.kept() > KEPT {
            tokio::task::yield_now().await;
        }

        // the first made no room for it: asked again, it is shared
        let again = ask(0);
        while lines.asked().back().unwrap().told.receiver_count() < 2 {
            tokio::task::yield_now().await;
        }
        // another past the count is told its answer, which isn't remembered
        let past = ask(2000);
        started(KEPT + 2).await;
        solver.go.add_permits(KEPT + 1);
        assert!(past.await.unwrap().0.is_ok());
        assert!(again.await.unwrap().1);
        for ask in first {
            assert!(ask.await.unwrap().0.is_ok());
        }
        assert_eq!((solver.started(), lines.kept()), (KEPT + 2, KEPT));
    }
}
