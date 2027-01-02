# Court Vision — Features Service

Compute-heavy work for [Court Vision](https://github.com/court-vision), served to the backend (the `api`
Railway service) over Railway's private network on **port 8080**.

Since the 2026-27 season this is **`optimizer/`**, Court Vision's optimizers in Rust: the **stream
planner**, a port of the backend's old `services/multi_stream_planner.plan_streams` that gives a plan as
good for the same input, the **streaming line**, a port of `services/streaming_line.matchup_line` that
solves a whole window's plans at once, and the **trade finder**, a port of the search in
`services/league_moves.find_trades` that finds the same trades to the last bit. The same binary serves
the league math (**`fantasy/`**): the league projection, the boards, the move ledger, the day's lineup,
the streamers, the matchup, the Draft lab, the category scores, the Week desk and the terminal's
commands. The Go lineup generator further down is a relic of Court Vision's origin: its code stays here,
but nothing builds, runs or calls it.

Beside it is **`engine/`**, the pricing engine: one place that estimates what an NBA player will do, and
knows nothing about fantasy. It is being built in steps (the "Pricing engine service" plan) and runs
inside the same binary: it prices every player from what Postgres holds now (a game counts as played
the moment it is final), rebuilds whenever gofer tells it something changed or the day turned,
checks each morning the data platform stores against its own build, and serves the backend's prices.

**`football/`** is the same for the NFL and **`baseball/`** for MLB: what every player will do in each week or on each day
ahead, priced under a league's scoring through the same trait (`sport/`) as basketball, so the league math doesn't know
which sport it is on.

**`terminal/`** is not part of the service: Court Vision's terminal views in Rust (ratatui), compiled to
Wasm for the web app's terminal pane and built natively as the `cv` command line. Nothing in it deploys
here; see `terminal/README.md`.

---

## The optimizer (`optimizer/`)

- **Language**: Rust (axum, tokio, serde)
- **Solvers**: stream plans go to a solver of our own first (`src/stream_solver/`, see
  [The stream solver](#the-stream-solver)), and to [HiGHS](https://highs.dev) when it gives up on one.
  HiGHS is 1.15.0 through `highs-sys`, built from source: the release that `highspy` 1.15.1 wraps, which
  the recorded plans were solved with, single-threaded, from the same start, on the same rows in the same
  order.
- **Container**: the root `Dockerfile` (Rust builder with cmake and libclang, then `debian:trixie-slim`);
  the service's own settings on Railway name it, the `/health` healthcheck and the paths whose changes deploy.

### Routes

| Route | Auth | What it does |
|---|---|---|
| `GET /health` | none | `{"status": "ok", "version": "<commit>"}` |
| `POST /hardware` | `Authorization: Bearer $METRICS_TOKEN` | A reading of how much memory and processor the container takes, sent to the metrics proxy. gofer's clock asks for it. |
| `POST /v1/stream/plan` | `Authorization: Bearer $FEATURES_TOKEN` | `plan_streams`'s arguments in, its plan out. A refused input is a 400 with the planner's reason. |
| `POST /v1/stream/line` | same | A window's players and free agents (each day's expected points, and a free agent's expected games) and its matchups in; each matchup's `matchup_line` out, every matchup and lane count solved side by side. |
| `POST /v1/trades/find` | same | A league's rosters and free agents (each player's expected points on each window day he plays, and the seats he can fill) in; the trades both sides gain from, each side's own free-agent moves and the search's counts out, players named by their index in the request. |

The pricing engine's and the league math's routes are in their own sections below.

Every `/v1` route needs the shared token `FEATURES_TOKEN`, set on this service and on the api. Without
it on this service, `/v1` answers 503: it never runs open. The api sends nothing without it either.

Each request is measured, by route, as `api.request`, and each rebuild of the prices as `engine.build` (`football.build`
and `baseball.build` for theirs): how long it took and what came of it. They go to the metrics proxy
([moxie](https://github.com/court-vision/moxie)) that `METRICS_URL` and `METRICS_TOKEN` name. Without both, nothing is
measured. engine/, sport/, football/, baseball/ and optimizer/ take its client at one commit: move all five.

Mappings a plan is asked with (`slot_counts`, `position_room`) travel as lists of pairs in the backend's
dicts' own order, because that order sets the order of the model's rows, and with it the solver's path
among equally good plans.

Solves and trade searches, up to seconds each, run on blocking threads, at most one per CPU but the last
at a time across every request (a burst queues rather than slowing every solve down). Every other question
takes milliseconds and has a queue of its own, one per CPU, so none waits behind a plan. A plan logs one JSON line, `stream_plan` with `ms`, `waited_ms`,
`spots`, `candidates`, `days`, `optimal` and `adds`; a window logs `stream_line` with `ms`, `matchups`,
`solves`, `shared`, `players`, `free_agents` and `days`; a trade search logs `trades_find` with `ms`, `waited_ms`,
`rosters`, `players`, `free_agents`, `days`, `tried`, `valued`, `lineups`, `kept` and `complete`.

A window's line runs each matchup in three stages (`src/stream_line.rs`): its players' worth and base,
then every lane count's plan (independent of each other, so solved at once), then the plan for the bottom
of its band. Matchups run side by side too, so a four-matchup window takes about as long as its slowest
matchup's two rounds of solves when the CPUs are free.

A matchup asked for twice is solved once (`src/shared_lines.rs`): its line hangs on nothing but its days,
adds, slots and what the engine expects of everyone on those days, so whoever asks with the same numbers
gets the same answer, waiting for it if it is still being solved. Any other number, a new price included,
is another question. The latest 64 matchups are remembered, in memory; `shared` in the log counts the
window's matchups that another ask had solved. An answer whose solves ran out of time, or failed, is not
remembered.
A solve goes on when the ask that started it hangs up, for the retry to find; one started past 64 at once
is shared too, but ends when nobody waits for it and is not remembered.

The trade finder (`src/trade_find.rs`) solves nothing: it seats lineups by the same matroid greedy as
the backend and adds up the same floats in the same order. Two things make that exact: Python's `sum()`
of floats is compensated (Neumaier's, since 3.12), so the port's `py_sum` is too; and Python adds up a
trade's days in the order it iterates a set of day indices, which the port rebuilds from CPython's
hash table (`PySet`). A search runs on one CPU, as a solve does.

### The contract

What every route takes and answers is written once, as the Rust types its handler reads and writes. CI turns
them into an OpenAPI document and publishes it to [typestry](https://github.com/court-vision/typestry), the
type registry, and the backend and the data platform call this service through types generated from it. So a
field's doc comment is what a Python developer reads beside it: write it for someone who has never opened
this repo. To see the document:

```bash
cd optimizer
cargo run --release --example contract --features contract > features.json
```

A handler takes its request's type and gives back `Answer<...>` (`src/answer.rs`), and `server::routes` lists it:

```rust
pub async fn projection(
    State(config): State<Config>,
    req: Result<Json<LeagueRequest>, JsonRejection>,
) -> Answer<WithEngine<LeagueProjection>> {
    let Json(req) = req.map_err(Refusal::unreadable(BAD))?;
    // ... or `return Err(Refusal::coded(status, message, code))`
    Ok(Json(WithEngine { answer, engine, ms }))
}

// in server::routes
.post("/v1/league/projection", "league_projection", league_routes::projection)
```

- `WithMs`, `WithEngine` and `WithBuild` put the service's own fields beside an answer's. `Refusal` is every
  status but 200, which the contract doesn't describe.
- Every type on the way derives `JsonSchema` and has a doc comment. Two types of one name are an error, so
  one called `Player` in its module takes a name of its own: `#[schemars(rename = "LeaguePlayer")]`.
- A new route also gets a line in `tests/contract.rs`. One that no service calls is `.unlisted(...)`.
- The route tests hold every request and answer they see to the contract (`tests/held`), so one real answer in
  a test is what proves a new type.

The backend, the data platform and this service deploy at different times, so a change has to suit a caller
that doesn't have it yet. typestry refuses one that doesn't ([its rules](https://github.com/court-vision/typestry#changing-a-contract)):

- An answer may gain a field, one that is always there too. A field it has keeps its type and never starts to
  be null. To take one out, mark it `#[schemars(extend("deprecated" = true))]`, and delete it once that is on main.
- A request may gain a field that has a default. It may lose any field, unless its struct is
  `deny_unknown_fields` (the preseason's and the morning's are): then that field is deprecated first too.
- A reader refuses a whole answer over a word it doesn't know. So the readers of a new one (a new case of an enum)
  deploy before this service does, and the variant is marked `#[schemars(extend("x-readers-first" = true))]`,
  which says that they will.

### How the backend uses it

The backend and the data platform ask this service and have no Python answer behind it: a question it
can't answer is an error the desk shows (`PRICING_UNAVAILABLE`). The Python that the three optimizers are
ports of was deleted in backend commit `6b2fcf6`; `203c502` is the last that has it.

### The stream solver

A stream plan says who holds each of a few roster spots on each day. HiGHS solves it as an integer program
of thousands of rows, a fifth of a second or more each time, and a streaming line asks for about 26. The
solver in `src/stream_solver/` is written for this one problem. It puts a price on what the spots share
(lineup seats, a player in two spots at once, one back too soon, a day's adds, a position's room), so that
each spot can be planned alone, exactly. That gives a ceiling no plan can beat. It lowers the ceiling by
moving the prices, builds plans along them, strikes out the players no better plan can use, and searches
what is left. A plan is given back only when it is proven best. `stream_solver/mod.rs` explains it in full.

- **How fast** (2026-12-24, 4 cores, the real projections and schedule, made-up teams): a streaming line of
  four matchups, 26 plans, took a median of 48 ms, against 1,355 ms with HiGHS alone. Of 544 plans from such
  lines and from two-week playoff matchups, it proved 542.
- **When it gives up**: past half a second's work, or a tenth of that when the adds can't run out, where
  HiGHS is quick. The work is counted, not timed, so the same question always gets the same plan. More than
  8 spots, or more than 32 adds when they are limited, go to HiGHS at once, and so does a request that
  gives less than a second. Every plan that goes on to HiGHS, a line's too, logs `stream_plan_to_highs`
  with the `ms` this solver spent on it, `spots`, `days`, `adds` and `players`.
- **Level plans**: both make the most points, then the fewest adds, then the fewest today. When several
  plans are level on all three, the two may name different players, and a line, which averages over the
  players picked up, can move a little with them.
- **Changing it**: `tests/stream_solver.rs` holds it to HiGHS on made-up plans that use every rule, and
  `tests/corpus.rs` on every recorded one. A new rule goes into the integer program in `stream_plan.rs` and
  into `Problem` (its `check` and its prices), or `stream_plan::problem` turns such a request away and
  HiGHS answers it.

### Parity

`optimizer/tests/corpus/stream_plan.jsonl.gz` holds calls the Python planner answered: those its own
tests make, seeded synthetic leagues run through the streaming line, and seeded lane plans with
position limits, Dime's keeps and blocks, waivers and per-day add limits. `stream_line.jsonl.gz` holds
the calls to `matchup_line` among them, and more with protected and injured players, chances to play
under 1 and waiver claims. `trade_find.jsonl.gz` holds every call to `find_trades` in its own tests and
48 seeded leagues of 4 to 12 teams, with the search's raw floats as Python added them up.
`tests/corpus.rs`, `tests/line_corpus.rs` and `tests/trade_corpus.rs` replay every one and fail on any
difference, the plans and lines with HiGHS alone. They replay those with our own solver first too, and fail
on a plan that isn't level with the recorded one or a lane that comes to something else. The recordings are
frozen: the Python that answered them is deleted, and so is the script that recorded them
(`scripts/dump_optimizer_corpus.py`, in backend commit `203c502`).

### Run and test

```bash
cd optimizer
cargo test --release            # HiGHS's debug build is too slow for the corpus
FEATURES_TOKEN=dev cargo run --release
curl localhost:8080/health
```

The first build compiles HiGHS (about two minutes) and needs `cmake`, a C++ compiler and `libclang`.

---

## The pricing engine (`engine/`)

Every estimate of what a player will do (his line each night, the chance he plays it, his minutes given
who is missing) comes from one crate, so no two screens price the same player differently. The engine
knows basketball and never fantasy: a league's scoring reaches it only as weights on a request, and
rosters, seats, replacement level and every rule about what a decision costs stay with the caller. The
optimizer may depend on the engine, never the reverse.

**Step 1:** the data platform's morning projection, a Python model there until Dec 2026, ported to Rust,
and the contract's types settled. This is the only copy of the model now.

**Step 2 (in shadow):** the engine reads Postgres and is served. For the newest `cv_live` snapshot the
data platform stored (a morning's build, or a rebuild after a note or the analyst's run) it reads that
morning's inputs (`load.rs`), builds, compares each of
its rows with the stored one and logs `engine_shadow` (outcome `same` or `mismatch`, with up to ten
examples). A night in `lines` is priced from the engine's own row, on every game fantasy counts (the Cup
final too), and sized for who it is against. The stored row alone does not price it.

**Steps 3 and 4 (prices read it; reruns on events):** nothing polls. gofer listens to the events
written to `ops.events` (a verdict, a note, a schedule change, a player's team, a stored snapshot, last
night's box scores) and calls `POST /v1/rerun` with them. A newly stored morning is built beside the
stored snapshot and compared; anything else rebuilds the current morning from what the tables hold now
(a few hundred milliseconds for the league) and publishes a new state only when a row or a night moved
(`engine_rerun`). Each state says whether it is the morning or a rerun (`basis`) and carries the morning
it stands on, with whether that matched the stored snapshot in full (`morning.matched`). The backend
prices from the engine's rows (`GET /v1/rows`) only on a matched morning, reruns included, and from the
stored snapshot otherwise; so a morning that does not match, or a restart in the middle of the day
(which rebuilds from what the tables hold then), keeps prices on the stored snapshot until the next
morning matches. On start the engine builds the newest stored morning by itself, trying again every
30 s until there is one.

**Pricing from now (2026-12-11):** nothing waits for the morning build. The day a state prices from
is the fantasy day (`service::fantasy_day`: it turns at 3 AM Eastern, as ESPN's does; never before the
stored morning), and the loader reads the game log through that day: a game of the day has lines only
once it is over (the data platform's live-stats run writes them at the final and records a
`box_scores.stored` event, which gofer reruns on), so it counts as played and its teams' games
ahead start the next day (`build_morning`'s `finished`, in lockstep with the data platform); their
tonight's availability verdicts are spent, and one the NBA's report already wrote for tomorrow's game
speaks for the next (`load::read_feed`). Its night
is still served, priced as the player's next game the way the row's timeline prices it, so the nights
keep the backend's shape. gofer also reruns as the day turns. A newly stored morning is still
built beside and compared (`engine_shadow`; `behind`, with nothing compared, when the day has already
turned past it), and the state is published whatever the comparison says: `morning.matched` is a
check on the port, not a gate. The backend prices from the engine whenever it answers on a day no
older than the stored snapshot's.

**How sure a chance to play is (`model::play_chances`, `load::read_feed`):** the curves behind it are a
regular's, by how many games in a row he has just missed. Three things are laid over them, all fitted on
five seasons of the NBA's injury reports. A
player down the bench plays a share of a regular's games (`play_share`). And each verdict of the injury
feed is read for the one game it is about: an "out" of the last game does not rule him out of the next,
it says he was listed, and his next game's chance is then what players with that word behind them went on
to play (`word_chance`: his team has not filed for the game yet, or has filed without him, or its report
names him available; or he missed the last one and no report ever said why). An "out" of the next game is
none of it, and any other status there keeps the chance its daily table gives (`nba.status_chances`), or
the one set by hand where the table has none for it (doubtful, 0.05).
The games after the next follow a missed player's word part of the way, half as far every two games.
The third is the second night of a back-to-back, when a share of the regulars rest (`second_night_share`):
lower the more he plays and the older he is, lower again while he is out, a little above another night's
at the end of the bench, and moved by his own season: how many second nights he played of those he had,
set against how often he plays at all, ten of them counting as much as the rest. Nothing is taken off a
first night, which regulars play like any other, nor off a next game whose chance a status or the reports
already give (above), which holds on a second night too. Each second night is a run of its own in the stored timeline, so a regular's
season is some twenty runs. The numbers are `games.second_nights`; a file without them reads every night
alike.

**His newest games, for the games just ahead (`Role::recent`):** the minutes a player has been getting are
read over about six games for the season to come, and over the last two or three for tonight: he is in
the rotation or out of it now, and next month's is another matter. So each game ahead reads both, the
newest games' share halving every so many games on, and smaller the more he usually plays, because a
regular's minutes come back to his usual ones after an odd night. Whether a player down the bench gets in at
all leans on the same newest games and fades at the same pace (`BenchShare`), without the part about
regulars, whose chance has no bench in it. The numbers are `minutes.near_memory` (how fast an older game
stops counting for tonight), `near_memory_half_life` and `near_memory_regular` (the usual minutes at which
the newest games count for nothing more); a file without them reads every game ahead alike. They were picked
on the replay below, not fitted by the data platform, whose fit carries them over. `role.recent_next` in
`/v1/players/{id}/explain` is his recent minutes as his next game reads them, beside `role.recent_minutes`,
the season's.

**His form (`model::rates_of`):** what a player does per minute is read off his whole season, every game alike,
and set against his projection. For the games just ahead his newest games count once more: a game half as much
every seven games after it, set against his rates as his season is against the projection, stat by stat. So a
starter keeps about half of what he did above or below his usual over his last ten games or so, less of it in
the stats that say little in a few games (steals, blocks), and a bench player keeps less. It is a part of the
near rates and fades with them, half every seven days ahead. The numbers are `near_rates.form_games` and
`near_rates.form_weight`; a file without them has no form. They were picked on the replay below, and a refit
moves them with the rest.

**What a player gets in his first games back (`model::return_ramp`):** the role part reads his recent
games and nothing about the hole in them, so on its own it gives a man back from three weeks out the
minutes he had before. The ramp takes a share of them off: larger the more of his team's games he missed,
about a third of it left in his second game back and next to none by his fourth, by the minutes he
usually plays (a player off the bench loses more to a short absence, because for him a missed game is as
often his coach's choice). A player who has not played this season has sizes of his own. While he is out
nobody knows which game is his first back, so each game ahead is short by every return the chances to
play allow, weighed by how likely it is; a known return date is one the chances already hold. A note on
his minutes replaces the ramped ones. The sizes are `minutes.return` in the coefficients; a file without
them takes nothing off. `role.short_next`
in `/v1/players/{id}/explain` is the share his next game is short of.

**A morning built to order:** two routes for the data platform, which has no model of its own, so the
morning it stores is the engine's. `POST /v1/morning` reads what the tables hold when
it is asked (the reads the engine's own state is made from) and answers with every player's row for
the day it names, on the notes written by hand, with the analyst's under them, or both from the one
read: the rows the morning pipeline stores under `cv_live` and the analyst as its pair.
`POST /v1/morning/try` prices one player as he stands and as a note would leave him, for the
projections editor's preview. Neither stores anything or moves the state the other routes answer
from: a stored snapshot still reaches that state through `POST /v1/rerun`, where it is then the engine
beside its own rows of a moment before. There is no Python answer behind either: without the engine
the data platform's run fails and the next one asks again.

**What the data platform asks of a season it does not read:** it writes the notes and the injury reports, and
what they mean is said here, by the rules a morning is built on. `POST /v1/notes/standing` takes stored notes
and says which parts of each still hold on a morning and why the rest does not (`notes.rs`), from when its
player and the teammate it waits on last played: the editor's page, the analyst and its digest.
`POST /v1/status/fit` takes two months of samples (a player, a date, the status he had that morning, whether he
played) and answers with the share who played, for regulars and for the rest, and whether those numbers beat
the hand-set ones on the later third of the dates (`status_fit.rs`). The data platform stores the answer in
`nba.status_chances`, where the next morning reads the newest adopted one.

**Who a game is against (`engine/src/opponent.rs`):** a player's row says what he does in a game like his
others, because the rest of a season is against everybody. A night is one game, so whoever prices one from a
row sizes it: each stat by what the opponent has given up this season over what the league makes, with ten
league games mixed in (after ten games half of what was seen counts, and before the first one nothing does),
and a little more goes in at home. The minutes and the chance to play stay as they are. `State::priced_on` is
the one way to price a night from a state, and `POST /v1/lines`, `GET /v1/changes` and the league's prices
(`fantasy/src/price.rs`) all read it; `contract::priced_on` alone gives the line in a game like his others.
Every final moves what two teams give up, and so, by a little, every night against them: a rerun publishes
that too. On eight past seasons the points of a game are 0.4% closer for it tonight, and 0.3% a month out.

**A stored morning scored (`engine/src/scorecard.rs`):** once a night's box scores are in, the data
platform sends the rows it stored on a morning with what each player did, and `POST /v1/morning/score`
answers with how far off they were. The rows are priced for the night the way every reader prices
them, so the same rows can be judged on that night or on one weeks later. Who the night was against is not
in a row: with the engine on it is read from the inputs saved with that morning, so a line is judged as it
was told. The answer is sums, so any
stretch of nights is scored by adding them up. The data platform stores each night's in
`nba.model_scores` and shows them on its Model page.

**The steps behind a line (`engine/src/steps.rs`):** asked with `steps`, that call also says how each line
came to be: his usual line, then what his last few games moved it by, then teammates out, the first games
back from an absence, how the league is scoring, a note on him, and the opponent. The steps add up. Each is
found by building the morning with its parts and every later step's taken away, on the inputs saved with the
morning, or on what a replay knows of it when none were, so seven builds: a quarter of a second a night. A
line's parts are the `live` ideas below, and each names its step, so an idea that is adopted shows up in its
step with no other change. The model in force is what is taken apart: where the last step ends can differ
from what was told on a morning priced by an older one.

**Past seasons through the engine (`engine/src/replay/`):** a program, not a route, that prices any past
morning again and scores it against what happened, so an idea for the model is tried on eight seasons in
seconds before anyone builds it. The mornings are built by the code that builds tonight's, and
scored by the code that scores last night's. What a past morning knew is put together in one place
(`replay::season`, whose comment lists what a live one knows beyond it): the box scores before it, the
NBA's own injury report of the evening before (or of the day itself, `--at evening`), the team each player
was last seen with, and the preseason projection made again from the three seasons before.

```bash
# once: a local copy of the tables, about ten minutes (in data-platform)
DATABASE_URL=postgresql://localhost/cv_replay python scripts/pull_replay_db.py 2019 2026

cd engine
export DATABASE_URL=postgresql://localhost/cv_replay
C=../../data-platform/static/cv_projection_coefficients.json
cargo run --release --bin replay -- seasons 2019-20..2025-26 --preseason $C --weights points.json
# a weight changed: every value is held to the model as it is, on the same nights
cargo run --release --bin replay -- seasons 2019-20..2025-26 --preseason $C --weights points.json \
  --ahead 0,7,28 --set minutes.half_life=2.5,4
# code changed: write the nights on main, then hold the branch to them
cargo run --release --bin replay -- seasons 2019-20..2025-26 --preseason $C --weights points.json --out main.jsonl
cargo run --release --bin replay -- seasons 2019-20..2025-26 --preseason $C --weights points.json --against main.jsonl
```

`points.json` is what each stat is worth (`{"pts": 1, "reb": 1, ...}`). A change reads as a share of the
typical miss, above 0% for better, and each distance is compared alone. It is called better when it is three
times what luck moves it, read from one month to the next (`replay::report`), and holds in three seasons of
four; between two and three times is a maybe.

**Ideas for the model (`engine/src/experiments.rs`):** three files in `engine/experiments/` keep what has been
thought of and what came of it. `ideas.json` is the list: an idea names the coefficients it changes and the
values to try, or says what the engine has to learn first. Some of them take a live part of the model away, to
see what it is worth. `replay try` runs them:

```bash
cargo run --release --bin replay -- try 2019-20..2026-27 --preseason $C --weights points.json \
  --idea shorter-memory --log experiments/log.jsonl
```

Every idea goes on the same scoreboard (`replay::board`): points, minutes, points at his real minutes and the
chance to play, for tonight, 7 days ahead and 28; points, minutes and games over the rest of the season; what
the night's three best pickups came to; how many close start-or-sit calls it had right; and tonight's points
once more by group of players. Tonight is scored twice, as that morning had it and as the lineups lock with
the day's injury report out: a rule that reads who is out can be right in one and wrong in the other. An
idea's values are picked on what it aims for, and each season is scored on the values the *other* seasons
pick, so a lucky value earns nothing (`replay::trial`). The verdict reads the whole board: better at
something, and worse at nothing by more than 0.2%, which is what the gate for going live allows
(`experiments::TOLERATED`). `--log` adds the run to the log, and a run is kept whichever way it went: the
point is not to try the same thing twice. `POST /v1/experiments` tells the list and the log, and the data
platform's Ideas page shows them, so a new run is there once the build that has it is live. `earlier.json` is
what was measured before the scoreboard, on the next game alone.

- A new idea that is code goes into the engine switched off: a coefficient the live file leaves out
  (`experiments::OPTIONAL`), so trying it is a number like any other and the morning's build does not change.
- A run belongs to an idea by its id. More values may be added to one, but an idea that becomes another one gets
  an id of its own.
- An idea is held to the file this build carries, also while a refit of it is live.
- What wins here is a candidate, not yet a change. The coefficients were fitted on some of these same seasons,
  and past mornings knew a little less than a live one does. Adopting it is its own change to the coefficients.
- An idea that goes live leaves the list with its runs (git keeps them) and comes back as a live part under
  an id of its own, to be taken away like the others; its `why` says what was tried on the way. The other
  ideas are then run again, because they are held to the live model.

**The numbers fitted again (`engine/src/fit/`):** the model's rules are code, and the 140 or so numbers in them
were fitted. A refit asks every one of them again what it should be, on the mornings the replay prices: each
miss is put beside what moving a number would have done to it, and least squares does the rest, first for the
chances, then the minutes, then the rates. A number the games say little about stays near where it is. The two
of who a game is against (`opponent`) are not asked: a night is sized with them as they are. Then the
gate: each season is priced on what the *other* seasons ask for, on the scoreboard above, and the refit passes
when it is better at something and worse at nothing, and for no group of players, by more than 0.2%.

```bash
cargo run --release --bin replay -- fit 2019-20..2026-27 --preseason $C --weights points.json --out fitted.json
```

The live service does the same on `POST /v1/refit` (two minutes on four cores), which the data platform asks for
when four weeks of new games are in, when a miss lasts, or when its Refit button is pressed. The answer is a row
of `nba.model_versions`.

**A refit's trial (`engine/src/fit/trial.rs`):** a refit that passes goes live on its own, after a week beside the
numbers in force on nights nobody had seen. Each morning the data platform asks `POST /v1/refit/trial` with the
nights that are over: both sets of numbers price the mornings that were saved, and both are scored on what
happened. After seven nights it held, unless its points, minutes or chances are worse by 0.2% or more and by more
than twice what luck moves them from night to night. On past seasons that let a good refit (0.12% closer on
points) through 91% of the time, and stopped one that was 0.3% further off 98% of the time.

Once a version is adopted, the next build prices on it, and drops back to the version adopted before it, or to the file in `engine/coefficients/`, when it is dropped. No deploy is
involved, and every stored row names the version it was priced on (`raw.version`, `...+fit-<id>`).

- A new part of the model still comes as code and a new file with a new `version`. Adopted versions are of the
  file they were fitted from, so they stop counting the moment that build is live: start the new file from the
  numbers of the version in force (`weights` in its row), or the refits since the last file are lost.
- The engine takes no version that has a value its own file does not, or lacks one of its. It logs
  `engine_weights_refused` and prices on its file.
- `replay ... --coefficients adopted` replays the version in force in the database it reads.

**A morning's inputs, saved:** asked with `"inputs": true`, `POST /v1/morning` also answers with everything
the build read, as one document of the engine's own (`replay::saved`). The data platform stores it with the
rows (`nba.morning_inputs`), because most of it is overwritten as the season goes on. `replay saved 2026-27`
builds every saved morning again and compares it with the rows that were stored: on the coefficients of that
morning they are the same in every field, and it exits with 2 when one is not. With `--weights` it scores
them too, `--set` and all: what an idea would have said on what was really known, notes included. The document
also holds the season's games and what the morning's nights were sized with (the `opponent` coefficients),
which no row says. A morning saved before the engine sized its nights has neither.

**The season as the engine reads it (step 6c):** asked with `"reading": true`, `POST /v1/morning` also
answers with `reading`: every player the model holds (the team it projects him under, his games, his
established minutes a game, the minutes of his last five games, how many of his team's games he has
missed in a row, whether he is yet to play), each team's regulars, and the games each team has left.
It is the season before any note, so it is the same whichever builds are asked for. The data
platform's analyst makes its screen and its reads' packets from it. Left out, nothing is added.

A reading agrees with itself, and the data platform refuses a morning whose reading does not: a
player is read once; a regular is listed once, under the team his own record names, with the same
absence and the same usual minutes as that record (to the last bit, or the one before it for a
regular yet to play); and a player a build expects to play is on a team with a game left. The corpus
test holds every recorded morning to that.

**The preseason projection (step 6b of "Facts in Python, processing in Rust"):** `POST /v1/preseason`
works out the line and the games expected of every rostered player for the season ahead: three seasons
of history aged through the fitted curve and regressed toward the player's role, blended with ESPN's
projection, with the curated adjustments applied last. Unlike a morning it reads nothing. The data
platform sends the facts it read (the seasons, ESPN's line, the adjustments resolved to numbers, who
is in the league now) and the coefficients, which are its file (`static/cv_projection_coefficients.json`
there), so new ones are a change there and never here. The answer is every player's line at each stage,
unrounded, and the rostered players there is nothing to project from, so a caller can tell a whole
answer from a part of one. The preseason pipeline (Aug 15 to Oct 31) stores the final lines under `cv`,
and the projections editor, which is open all year, shows the stages and tries an adjustment by asking
again with it in place.

Its numbers are fitted once a year, by hand, when the season's totals are in `nba.player_history`
(`engine/src/fit/preseason.rs` says what is fitted and what was chosen). On a local copy of the tables
(`scripts/pull_replay_db.py` in the data platform makes one):

```bash
cd engine
export DATABASE_URL=postgresql://localhost/cv_replay
C=../../data-platform/static/cv_projection_coefficients.json
cargo run --release --bin replay -- preseason --preseason $C --weights points.json --out $C
```

With `"owed": true` a `lines` night also names, teammate by teammate, the minutes each regular's expected
absence adds to the player's (`owed`), and his minutes with every regular available
(`available_minutes`): the role part is linear in the missing minutes before its clamp, so the shares
sum to the difference. A note that holds only while a teammate is out does not hold with every regular
available, so what it adds is owed to that teammate. The Breakouts list reads them.

A missing regular's minutes count for more when he plays the player's position (`nba.players.position`):
each is weighed by 1 + lift x (overlap - 0.6), overlap 1.0 for the same first letter, 0.6 for a letter in
common, 0.3 for a forward beside a guard or a center, 0.0 for a guard and a center, and 0.6 for a player
with no position (so his minutes count as before). The lift is `position_lift` in the coefficients
(fitted by the data platform), and `owed` shares a night's gain by the same weights.

| Setting | |
|---|---|
| `DATABASE_URL` | Postgres, over the private network. The engine works in the role `features` there, which may read the `nba` schema and nothing else (migration 0102 in the backend). Unset: the engine is off, its reads answer 503 and `/v1/rerun` answers 200 with nothing done |
| `ENGINE_ANALYST_LIVE` | Whether the analyst's notes are read, as the data platform's `ANALYST_LIVE` (default true) |

| Route (Bearer `FEATURES_TOKEN`) | |
|---|---|
| `POST /v1/lines` | Each player's nights in a range: chance, minutes, line (or a value with `weights`); `owed` on request |
| `GET /v1/players/{id}/explain` | The parts of his estimate: skill, role, games, the note in force |
| `GET /v1/state` | The state answering now (`basis`, `morning`), and the last morning's comparison (`shadow`, `problem`) |
| `GET /v1/changes?since=N` | Who moved between two kept states |
| `GET /v1/rows` | Every player's row as `nba.player_projections` stores it, from the state answering, with that state |
| `POST /v1/rerun` | gofer's events: rebuild, and answer once the new state is published (503 when Postgres can't be read) |
| `POST /v1/morning` | The data platform's morning: `{season, as_of, notes: ["hand"], ["analyst"] or both, reading?, inputs?}` -> every player's stored-shape row per build, what was read, with `"reading": true` the season as the model reads it, and with `"inputs": true` everything the build read, to be stored (400 for a request it can't build, 503 when Postgres can't be read) |
| `POST /v1/morning/try` | One player as he stands and as a note would leave him: `{season, as_of, analyst_notes, player_id, note}` -> `before`, `after` (line, games, timeline) and how the note stands; both sides null when he is not projected |
| `POST /v1/notes/standing` | How stored notes stand on a morning: `{season, as_of, notes: [{player_id, note}]}` -> for each, in the order asked, whether it is in force, due to be read again or ended, which of its parts apply and why the rest does not (503 when Postgres can't be read) |
| `POST /v1/status/fit` | The chance behind each injury status: `{samples: [{player_id, game_date, status, played}]}` -> the share who played by role and status, how many of each were seen, how it did held out against the hand-set chances and whether it is adopted (503 when Postgres can't be read) |
| `POST /v1/refit` | The model's numbers fitted again on past seasons: `{seasons, weights, preseason}` -> the coefficients they come to, every number that moved, and the scoreboard against the ones in force with whether it passes the gate. Minutes of work, one at a time (409 beside another; 400 for a request it can't fit, 422 for seasons it can't fit on, 503 when Postgres can't be read); it changes nothing |
| `POST /v1/refit/trial` | A refit beside the numbers in force, on the nights since it was made: `{version, season, nights, weights}` -> the nights both were scored on, points, minutes and the chance to play against each other, and whether it is still running, held or did harm. A few seconds; it takes its turn with the refits (409 beside one, 422 for a version that is no refit of the engine's file) and changes nothing |
| `POST /v1/experiments` | What has been tried on the model: `{}` -> every idea with its runs on past seasons, the newest first, and what was measured before the scoreboard (reads no table) |
| `POST /v1/morning/score` | How a stored morning did on a night: `{as_of, game_date, weights, players: [{player_id, line, raw, age, average, had}]}` -> sums of the misses in points, minutes and each stat, his season's average scored beside them, the chance to play in bins, the same by group, and each player's night with his whole line and box score, as lists in the order of `figures`. With `steps: {season}`, also the line after each step of the model, for each player and summed (`no_steps` says why when they can't be told; the score stands without them) (400 for a request it can't score; 503 when the inputs saved with that morning can't be read; answers with the engine off, on the rows as they are) |

| Module | What it holds |
|---|---|
| `model` | Skill per minute (now, at the level the league is playing to, and over the season), role by who is missing and where he plays, the chance he plays each game left |
| `notes` | What a season note means on a morning; the analyst's notes under the ones written by hand |
| `snapshot` | A morning's build, and each player's row as `nba.player_projections` stores it (`cv_live`) |
| `contract` | `lines`, `explain`, `state` and `changes`: what a caller asks and what comes back |
| `morning` | A morning built to order for the data platform (its rows, by hand and with the analyst's notes; the season as the model reads it), and a note tried on a player |
| `scorecard` | A stored morning's rows against a night's box scores: the misses summed, by measure, by group and player by player |
| `steps` | A night's lines taken apart: what each part of the model moves them by |
| `replay` | Past mornings priced again and scored the same way: a season put together as it was known, a stored morning's inputs, two runs compared (`src/bin/replay.rs`) |
| `preseason` | The preseason projection, from the request alone: the statistical line, the blend with ESPN's, the adjustments |
| `fit` | The coefficients fitted again on past seasons, and whether the result may go live |
| `coefficients` | The fitted coefficients: the file this build carries (`coefficients/`), or a refit of it |
| `load` | A morning's inputs and the stored rows, read from Postgres as the data platform reads them |
| `service` | Refresh on request: a new stored morning is built and compared, anything else reruns on the day as it stands; keep the states |
| `compare` | Two stored rows compared as their JSON numbers |
| `pyfloat` | Python's float sum (compensated in 3.12), `round` and `min`/`max`, so the numbers match to the bit |

**The recorded answers.** `tests/corpus.rs` prices every morning in `tests/corpus/` again: seeded seasons
on the NBA's real schedules, with injuries, trades, late signings, verdicts and notes of every kind,
from the second day of a season to the day after its last game. Every player's stored row must be the
one recorded, and his unrounded expected games, minutes and line the same float to the last bit. 25 of
the 29 mornings were recorded from the Python model this was ported from, on two older coefficient files,
so they still say the port is right. The four on `whole` are the engine's own: that file has the
opponent and a player's newest games in it, and they hold his next night too, priced for who it is
against. What a price is meant to do is said apart, in `tests/rules.rs`: the model's rules, each on a
season small enough to check on paper.

The same mornings are saved and read back (`replay::saved`), and built again they give the same rows.
The season as the model reads it (`reading`) is held on them as well: his team, games, streak and his
team's games left must be the recorded row's, his last minutes the box scores', and nobody established
at twenty minutes may be missing from his team's regulars.

`tests/preseason.rs` does the same for the preseason projection, on 15 made-up leagues (veterans, rookies
ESPN alone projects, players ESPN skips, retired players, the short seasons, adjustments of every kind,
coefficients with their parts switched off), and for the fit of its numbers, on the made-up totals of 12
seasons.

```bash
cd engine
cargo test --release -- --nocapture     # prints each morning's players and time
```

A change that is not meant to move a price moves none of these. After one that is, write the answers down
again and commit them with it. The recorder says how many players moved on each morning, which belongs
in the pull request:

```bash
cargo test --release --test corpus record -- --ignored --nocapture
cargo test --release --test preseason record -- --ignored --nocapture
```

New coefficients alone move none: the mornings name their own (`tests/corpus/coefficients.json`). A new
part of the model needs mornings of its own. Add its file there under a new name and a copy of a few lines
of `mornings.jsonl.gz` that name it, with `expected` empty and `"nights": true`, then record.

How each number was fitted the first time is in the `_fit` blocks of the coefficients and, as code, in the
data platform's history: `fits/` and `scripts/fit_live_projection.py` as of commit `8b4fa50`. Now
`engine/src/fit/` fits them all.

The Postgres reads have their own check, on the tables that the backend's migrations make. The data platform's script fills
them with one of these seasons and stores a morning in them, the way the morning's run does, by asking an engine for it. One
script does it all, on an empty database on localhost, with the Python of the data platform's `.venv`:

```bash
createdb cv_engine
DATABASE_URL=postgresql://postgres@localhost:5432/cv_engine engine/tests/on_the_real_tables.sh ../backend ../data-platform
```

CI runs it when the engine changes (`.github/workflows/engine-tables.yml`), and the backend runs that workflow when a migration
does.

### A game's win chance (`engine/src/game_chance.rs`)

The one estimate about games rather than players: the home side's chance to win an NBA game at each of
its score snapshots, which the Scout game sheet shows with its margin chart (the chance now, and at
any point the chart is dragged to). It is Stern's random walk: before the tip the home side is
expected to win by `1.7 + 1.1 x (its strength - the visitors')`, a team's strength being its average
margin this season with 15 games of 40% of last season's average mixed in; with a share `r` of
regulation left (an overtime's seconds count the same way) it wins with chance
`Phi((lead + 1.5 x expected x r) / (20.5 x sqrt(r)))`. A final is won or lost; level at the buzzer
is an overtime to come.

Fitted 2026-12-16: the expected margin on the finals of 2025-26 and 2026-27 to date (1,612 games, each
rated on the games before it; residual spread 14.6 points), the in-game weight and spread on every
in-play snapshot of 2026-27's 381 finished games to date (56,702 moments, each game weighted the same;
log loss 0.462). The spread is wider than the finals' because leads shrink, and the weight on what was
expected keeps the tip's chance where the finals put it. The constants are in the module with how
they were fitted; a refit changes them there.

| Route | Body | Answer |
|---|---|---|
| `POST /v1/games/chance` | `{home: {season: {games, margin}, last_season: {games, margin} or null}, away: {...}, moments: [{period, clock, home_score, away_score, status}]}` | `expected_margin` (the home side's, before the tip), `pregame` (its chance then), `chances` (its chance at each moment in the request's order; null where an in-play clock can't be read), `ms` |

A negative score, or a record past 100 points a game either way (any margin over no games), answers
400 `GAME_CHANCE_BAD_REQUEST`, so every chance in a 200 is a number.

A formula per snapshot, so it runs on the request's own thread with no permit. A body the backend never
sends is a 400 `GAME_CHANCE_BAD_REQUEST`, and the sheet shows no chance (the backend never works one out
itself). Log: `game_chance` (`ms`, moments, unread, expected_margin).

---

## Football's model (`football/`)

What every NFL player will do in each week ahead, and the chance he plays: football's answer to `sport::Source`, as
`basketball/` is over the engine. The league math asks both the same questions, so a football league goes through
the same routes with `"sport": "nfl"`.

- **Facts**: the four `nfl` tables, which data-platform's `nfl-week` (ESPN: teams, injury words, the schedule, ESPN's own
  projections) and `nfl-stats` (nflverse: what was done, depth charts, practice reports, betting lines) fill. ESPN's
  id is the player's id, a defense's too.
- **A build** (`state.rs`) walks the last five seasons week by week, then prices every game to come, in a third of a
  second. `POST /v1/rerun` with `{"sport": "nfl"}` builds again; nothing here watches a clock.
- **A week is one lineup day**, filed under the Tuesday it opens on. A team whose game is over has no night left in it.

The model (`model.rs`), each step a straight line through a few numbers:

1. the team's day: throws, carries, yards and touchdowns, from its last games, the opponent's and the betting line
2. his share of the throws, carries and targets: his recent weeks and longer record, snaps, depth chart, and what
   missing teammates leave
3. what he makes of each: his own rate, held hard to his position's, sized by the team's day
4. ESPN's projection taken for a part of each stat, where there is one. Kickers and defenses do better without it

`chance.rs` says how likely he is to play: this week by the injury report and how he practiced, or by the games he has
been missing, and the weeks after by what became of others who stood as he does. One on a practice squad hardly
ever plays, unless ESPN projects him. Who starts at quarterback is ESPN's word first: nflverse's names come late. `worth.rs` turns a line into a
league's points, with the chance of what a line can't hold: a 100-yard game, the points a defense allows.

**How good it is.** PPR points a game, 2023 to 2026, each season projected by a fit on the seasons before it alone, for
everybody who played, had a projection from ESPN too, and was expected 5 points of by either. The typical miss (and the
root of the mean square):

| | games | ESPN's own | this model alone | what is served |
|---|---|---|---|---|
| Quarterbacks | 2,099 | 6.17 (7.69) | 6.06 (7.60) | 6.04 (7.57) |
| Running backs | 3,828 | 5.30 (6.82) | 5.36 (6.99) | 5.25 (6.79) |
| Receivers | 6,096 | 5.41 (6.94) | 5.36 (7.03) | 5.33 (6.90) |
| Tight ends | 2,256 | 4.78 (6.14) | 4.76 (6.20) | 4.73 (6.13) |
| Kickers | 2,079 | 3.71 (4.67) | 3.65 (4.61) | 3.65 (4.61) |
| All | 16,358 | 5.18 (6.66) | 5.15 (6.73) | 5.11 (6.62) |

What is served misses by 0.07 points a game less than ESPN (give or take 0.01), and by less in 59 of the 70 weeks. That is
a small edge on a noisy thing, 1.4% of the typical miss and 0.7% of the root of the mean square: most of a week's miss is
luck that nobody projects. This model alone has the smaller
typical miss but the bigger misses, and is no better than ESPN. Trees over the same numbers did no better, and neither did
expected touchdowns from where the ball was thrown and carried.

```bash
cd football && cargo test --release
# fit again on the past seasons (5 s): writes coefficients/football.json and prints the table above.
# The folder is what data-platform's scripts/nfl_history.py writes
cargo run --release --bin fit -- <folder> <version>
```

nflverse's data is under CC BY 4.0: a page that shows these numbers credits it.

---

## Baseball's model (`baseball/`)

What every MLB player will do on each day ahead, and the chance he plays: baseball's answer to `sport::Source`. A
request with `"sport": "mlb"` is priced from it.

- **Facts**: the five `mlb` tables, which data-platform's `mlb-facts` fills from ESPN: the schedule, what everybody did in
  each game, who is hurt, who is named to start, and ESPN's projection of the rest of the season. It projects no day.
- **A build** (`state.rs`) walks this season and the two before it game by game, then prices every game to come, in
  under a second. `POST /v1/rerun` with `{"sport": "mlb"}` builds again; nothing here watches a clock. The part that keeps
  the newest state is `sport::pricing`, football's too.
- **A hitter and a pitcher are two kinds of player**, and one who does both has a day of each. His slots say which he is, and
  so does what ESPN projects of him: it lists a few who changed trades under the old one. A day with two games has a
  chance of up to 2.

Two questions, each with its own numbers:

1. **What he does in a game** (`model.rs`): his own record, the newest games counting most, laid on ESPN's projection of
   him. Each stat has the speed at which old games fade, and the number of times at bat (or batters) that ESPN's word is
   worth, that foretold it best. How often he comes to bat in a game, or how many batters he faces, also starts from what he
   has long done, and its start is another one for a team's first 15 games, when everybody's record is old. A rate is counted
   as so many times the league's, because the ball flies one year and not the next: homers came to 0.83 to 1.22 of what ESPN
   projected of the league. Each season counts half as much in the fit as the one after it (pitchers batted until 2021). Who
   he plays against and where isn't in it.
2. **Whether he plays it** (`chance.rs`). A hitter or a reliever by how much his team has used him lately, how many games
   he has missed and ESPN's share, and a reliever by the pitches he threw in the last three days. A starter by his turn: how
   many games and days ago he last started, laid from one start to the next. Who ESPN names starts (4,825 of the 5,003 it
   named in 2026 did), on the injured list or not, and one it calls out plays nothing else until the games it still expects
   of him are all that is left. Each pitcher is counted by himself, so a game's starters may not add up to one: about one in
   the week ahead and up to 1.2 further on, which puts the starters' later weeks 0.4 to 1.4 points high. Holding them to one
   put them further off. What a day-to-day player keeps isn't fitted: ESPN keeps no old word on who was hurt.

**How good it is.** Points of ESPN's default league over a week, on every Monday of 2022 and 2023, each by a fit on the
seasons before it alone, for everybody whom either expected 7 points of. The typical miss (and the root of the mean square):

| | weeks | ESPN's season, shared out by game | served, no starter named | served |
|---|---|---|---|---|
| Hitters | 11,499 | 7.02 (8.86) | 6.48 (8.29) | 6.48 (8.29) |
| Starters | 6,646 | 9.82 (12.49) | 9.16 (11.58) | 9.00 (11.39) |
| Relievers | 3,767 | 6.85 (8.62) | 6.33 (8.03) | 6.33 (8.03) |
| All | 21,912 | 7.84 (10.06) | 7.27 (9.37) | 7.22 (9.30) |

A whole season as seen before opening day, which is what a draft goes by, for the 793 players whom either put at 200 points,
the nine who then never played among them:

| | players | ESPN | on average | served | on average |
|---|---|---|---|---|---|
| Hitters | 456 | 93.0 (117.1) | 61 too high | 87.4 (108.1) | 26 too low |
| Starters | 252 | 115.9 (144.4) | 68 too high | 108.6 (131.2) | 3 too low |
| Relievers | 85 | 80.9 (100.6) | 51 too high | 84.5 (101.5) | 45 too low |
| All | 793 | 99.0 (124.9) | 62 too high | 93.8 (115.3) | 21 too low |

It is nearer the mark, not better at the order: among hitters, starters or relievers ESPN's list and ours do about equally well,
and over everybody ESPN's does better (a rank correlation of 0.53 against 0.48). Relievers come out too low because the
fit doesn't know who will close.

So **a draft goes by the middle of the two** (`model::season`, `Source::seasons`): every stat and the games of the rest of his
season, half ESPN's word and half ours, and no more games than his team has. Before 2019, 2021, 2022 and 2023, for the 1,572 worth drafting, ESPN's points were 102
off, ours 97 and the middle 93, the nearest or as near for hitters, starters and relievers alike, and its order is as good as
ESPN's. A player nobody has signed is given the longest schedule there is, so that he is on a board while he waits for a team.
One who hits and pitches has a season of each, and hits only on the days he doesn't start.

Two things flatter it. ESPN's is the projection it made before the season, the only one it still has, and in season it has
a newer one, which is served too. And the last column knows the starters of the first three days, all of whom did start. So
fit it again once a season of ESPN's daily word is stored.

```bash
cd baseball && cargo test --release
# fit again on the past seasons (15 s): writes coefficients/baseball.json and prints the table above.
# The folder is what history.sh writes
cargo run --release --bin fit -- <folder> <version>
```

---

## The league math (`fantasy/`)

Every rule that needs a league, over the pricing engine: step 2 of the "Facts in Python, processing in
Rust" plan. The backend sends one **league request** (`fantasy/src/request.rs`), what only it can
read: the league's scoring as weights on the engine's stat keys (and `min`), its lineup slots, the
season calendar's week boundaries, the matchups (periods, schedule, the live score of the current one),
standings, rosters with their ESPN slots, free agents, today's games under way, and the seed of the
season's runs. Players are named by NBA id; one the engine doesn't project plays no games.

The crate prices every player in process from the engine's newest state (`price.rs`): each of his
team's nights from the schedule the engine reads (`nba.games`), at the engine's line under the
league's weights (floored at 0) and its chance he plays. Then it seats every roster day by day
(`seat.rs`, greedy with augmenting paths), projects the league and plays the rest of the season
`runs` times (10,000 unless the request says otherwise, at most 50,000; `projection.rs`, `odds.rs`: xoshiro256** seeded from the request, so the same league
on the same day plays the same runs and a move tested with the same seed changes only what it
changes), prices players over a window (`values.rs`) and tests a move (`moves.rs`). It reads no
database, ESPN or clock, and depends on the engine, never the reverse.

| Route | Body | Answer |
|---|---|---|
| `POST /v1/league/projection` | a league request | `services/league_projection.project`'s fields: every team's weeks, ranks, projected wins, playoff, title and seed odds; every matchup of mine with its win chance; the league's benchmarks |
| `POST /v1/league/values` | `{"league": ..., "window": {"key", "first", "last"}}` | `league_values.price_league`'s fields: every rostered player and free agent over the window and the rest of the season, and the tiers: each roster's Nth best against the league's, by value (`tiers`) and by what each adds to his own lineup (`lineup_tiers`) |
| `POST /v1/league/move` | `{"league": ..., "move": {"give", "get", "add", "drop", "partner", "from_day"}}` | `league_moves.move_test`'s fields: both teams and every matchup ahead, with and without the move |
| `POST /v1/league/trades` | `{"league": ..., "window": {"key", "first", "last"}, "search": {"protected", "partner", "from_day", "kept", "valued"}}` | `league_moves.find_trades`' fields: the trades both teams gain from, best for you first, and each side's free-agent moves before any trade (`optimizer/src/league_trades.rs` works out the finder's inputs from the engine's prices, then runs the trade finder's search) |
| `POST /v1/league/line` | `{"league": ..., "line": {"matchups": [{"days", "adds"}], "slot_counts", "rehold_after", "players", "free_agents"}}` | the streaming line's `matchups` (as `/v1/stream/line`), `solves`, and `players`: your roster's points per game and NBA team as the engine prices them (`optimizer/src/league_line.rs` builds the line's request from the engine's prices: each night's line at its chance) |

Each answer adds `engine` (the state it was priced from: `version`, `as_of`, `built_at`,
`stored_run`) and `ms`. A request the backend never sends is a 400 `LEAGUE_BAD_REQUEST`, a body that
doesn't parse as the request included (JSON `{"error", "code"}`, never axum's plain-text 422); a window or
move the league can't take is a 422 with the backend's own code (`LEAGUE_VALUES_*`, `LEAGUE_MOVE_*`);
without an engine state, 503. Logs: `league_projection`,
`league_values`, `league_move`, `league_trades` (with `ms`, `waited_ms`, teams, players, runs, the
state's version) and `league_line` (with `priced_ms`, matchups, solves, shared, players, free agents, days).
The line's and the trades' days are the engine's nights: a day's points are that night's line under
the league's weights at its chance, where the backend's Python priced every night at one value a
game.

**Parity** (`fantasy/tests/parity.rs`): four made-up leagues (no real players), each run through the
backend's Python by `fantasy/tests/fixtures/gen_parity.py` with the request and the per-night prices
the Python read. Every number matches to the rounding the desks show, except what the runs draw
(odds within 0.03, projected wins within 0.2 of numpy's draws). The same fixtures carry three trade
searches and a streaming line per league, which `optimizer/tests/league_parity.rs` checks: the trades
and the lines exactly as Python found them, and the line's request day for day.

**These fixtures are frozen**, and so are the boards', the ledger's, the day's, the streamers' and the
matchup's below: they are whole answers of the backend's Python, which is deleted. The last backend commit
with what each script imports is `99bf8af` for `gen_boards.py` and `gen_ledger.py`, and `203c502` for
`gen_parity.py`, `gen_day.py`, `gen_stream.py` and `gen_matchup.py`.

```bash
cargo test --release
cd ../optimizer && cargo test --release --test league_parity
```

### Who plays, and where it counts

A sport's source says of each player what each of his team's days holds for him (`Projected::on`), so the league
math never takes a team's game for his. In basketball and football every one is. A starting pitcher has one in five,
and a doubleheader is one day worth both games.

Baseball has two kinds of player, hitters and pitchers, and each starting slot counts one of them (`player` in
`sport/sports.json`, from cv-core). So a day is worth something for each kind (`ByKind`): one who hits and pitches is
seated where the whole lineup gains more, and a catcher who once pitched is worth nothing in P. A day may be worth less
than nothing there. Whoever has such a day is left out, and his spot stays empty if nobody else fits.

The desk draws each of them by the same rule: in a category league one who hits and pitches shows the line of the slot
he is in. A line holds only counts, so a day's ERA or average is worked out from both sides' sums. A side that hasn't
pitched yet has no ERA (`without` on a bar) and nobody leads it. Who sat out a game that is over reads as one who didn't
play, not as one still to come.

### The limits on starts and innings (`fantasy/src/limits.rs`)

A baseball league may count only so many starts in a matchup. ESPN's rule: a day that begins below the limit counts
whole, even where it goes over, and nothing that starts on the days after does. Relief always counts. `best_use` finds
which of the starts left to make, from the last day back, and three questions keep to it when they carry a `limit`
(`stat`, `most`, `before`, `today`):

- the matchup's what-if counts the starts each side's best use keeps, before the moves and after them, and says how
  many each side ends with (`limit` in the answer);
- the day's lineup leaves out a pitcher whose start is better kept (`limit` with the matchup's `last_day`), and has him
  hit instead if he can. It takes no more starts a day than there are slots for, and keeps none for a player on IR;
- the streamer list's `score` counts a pickup's starts up to `last_day` for what they add to your `staff`'s best use of
  those left. The swap weighs a pickup beside the staff without the man it drops.

A pitcher who hits too is worth his bat on a day his start isn't made, so his start is worth what it adds to that.

A category league may ask for so many innings (`minimum` in the what-if: `stat`, `least`, `so_far`, `loses`). A side
that ends short loses the categories it names: in the record when it is projected to, in the win chance by how likely
it is to. No question about basketball or football carries either.

### The standard boards (`fantasy/src/boards.rs`, `valuation.rs`)

Step 3a of the same plan: where every player ranks for nobody's league in particular (ESPN's default
points weights or the standard nine categories, 12 teams, 13 rounds, ESPN's default playoff weeks on
the season's calendar). `valuation.rs` is the Draft lab's ladder (the backend's
`services/valuation/engine.py`): G-scores against a cohort of 156 found in three passes, effective
games with the playoff weight, a missed game played by a replacement when the live projection says
which games he misses. `boards.rs` builds the pool as the board does: in season each projection
blended with this season's games (10 games of prior), a player nothing projects valued off this
season alone from 10 games, and over that the morning's stored live projection, its line and its
chance for every game left. These routes read no engine: the data platform sends every fact, so they
answer with the engine off too.

| Route | Body | Answer |
|---|---|---|
| `POST /v1/boards/daily` | `{season, today, in_season, calendar: [{number, start, days: [[teams]]}], scoring: {weights, categories, playoff_weight}, projections, season_rows, current_team, live: {as_of, rows}}` | both boards (`daily_boards.build`'s fields): `model`, `as_of`, `live_as_of`, `playoff_weeks`, `counts`, and per player `line_source`, `season_gp`, `points` and `categories` (`rank`, `value`, `score`, `games`), in points order |
| `POST /v1/boards/standard` | `{calendar, scoring, players: [{player_id, line, games, team, dd_rate, td_rate}]}` | the projections editor's ranks (`standard.standard_ranks`' fields) in the order sent, with `league_size`, `rounds`, `playoff_weight`, `playoff_weeks` |

A request the data platform never sends is a 400 `BOARD_BAD_REQUEST`. Logs: `boards_daily`,
`boards_standard` (`ms`, `waited_ms`, players). **Parity** (`fantasy/tests/boards.rs`): made-up pools run through the backend's own
`DraftBoardService._fetch_inputs` (its reads swapped for the facts) and `daily.build`, on the live
projection, on the blend and before opening night, and the editor's pool through `standard_ranks`
(`fantasy/tests/fixtures/gen_boards.py`); every player in the same place, every number the same.

```bash
cargo test --release --test boards
```

### The move ledger's scoring (`fantasy/src/ledger.rs`)

Step 3b: what each add and drop earned. The data platform's `move_ledger` pipeline finds a league's
moves (the day-to-day differences in its stored rosters, and who made each), reads the box scores
of the players they touched, and sends both with the league's scoring (`cv_core.league_scoring`).
Each move is scored over three windows from the day it counted: the day, the rest of its matchup,
and two weeks. Each side's games are its player's games in the window; the add also carries the
games he sat in an active slot on this team (`counted`). Points leagues get each side's points and
`net`; category leagues each side's totals and, with both sides, the categories the add won, lost
and tied (`edge`). A window that ends after the last box score is not `complete`.

| Route | Body | Answer |
|---|---|---|
| `POST /v1/ledger/score` | `{scoring: {format, point_weights, categories}, stats_through, games: [{player_id, date, line}], moves: [{day, matchup_end, add: {player_id, active_days}, drop: {player_id}}]}` | `moves`: per move sent, its `day`, `matchup` and `two_weeks` windows (`score_window`'s fields) |

A request the data platform never sends is a 400 `LEDGER_BAD_REQUEST`, and that league's rebuild
fails until the next poll. Log: `ledger_score` (`ms`, `waited_ms`, moves). **Parity**
(`fantasy/tests/ledger.rs`): two made-up leagues (points with fractional weights and double-doubles,
11 categories with A/TO) scored by the backend's own `score_window` (`gen_ledger.py`); every window
the same.

```bash
cargo test --release --test ledger
```

### The day's lineup (`fantasy/src/day.rs`)

Step 4a: who starts today, who goes to IR, and the late-scratch reaction, planned over one board and
ordered by the engine's prices for that day. A port of the backend's fill-only planner
(`services/lineup_planner.py`: tiers, chains of shifts, IR housekeeping, `ir_first`,
`plan_reaction`). Only the order changed: a player the engine prices is worth his expected points on
the day (his night's line under the league's weights, times the chance he plays) when his team
plays, and his expected points per game ahead when it doesn't; IR's choices read the second. A
category league sends its `categories` instead of `weights` and is priced at category value (see
"A league's scoring" below). A player the engine doesn't price (no NBA id it carries, or no engine
state) keeps the value the backend sends.

The backend keeps the board read from ESPN, our verdicts, Dime's holds (turned into `pinned` and
`sitting`), validation and every write. Slot ids and status words come in `rules`, as cv-core
spells them.

| Route | Body | Answer |
|---|---|---|
| `POST /v1/day/plan` | `{day, weights, categories, rules, slot_counts, players: [{player_id, nba_id, name, slot_id, eligible_slot_ids, has_game, locked, injured, game_note, status, verdict, value}], pinned, sitting, fill: {statuses, ir_first}, ir: {playing}, reaction: {trigger_player_id, statuses}}` | `values` (per player: `day`, `ahead`, `projected`), and the asked parts: `fill` and `reaction` (`moves`, `unfilled`, `summary`), `ir` (`kind`, `player_id`, `move`, `blocked_reason`); `engine` (null when it has no state) |

`statuses` picks the board a part plans on: `espn` (ESPN's own statuses) or `verdicts` (ours where we
have one). A request the backend never sends is a 400 `DAY_BAD_REQUEST`, which the backend shows
as an error. Log: `day_plan` (`ms`, `waited_ms`, players, projected). **Parity** (`fantasy/tests/day.rs`): 900
seeded random boards (locks, verdicts, Dime's pins and overrides, full and empty IR) planned by the
backend's own `steering.fill_with`, `plan_ir`, `ir_first` and `plan_reaction` on the values sent
(`gen_day.py`); every move, unfilled slot, summary and IR action the same.

```bash
cargo test --release --test day
```

### The streamer list and the day's swap (`fantasy/src/stream.rs`)

Step 4b: the Week desk's free agents (the week's list and a day's list) priced and ordered by the
engine, and the daily actions' pickup and drop. Each free agent's game days in the matchup (the
backend's calendar) are priced at the engine's expected points, his line under the league's weights
times the chance he plays, to 2 decimals; he is priced only when every one of them is one of his
team's nights in the engine, as the backend's `live_prices` did, and otherwise counts his stored
average. The list is ordered by what one pickup is expected to score: every game he has left in the
week's list; that day, and the next on a back-to-back, in a day's list. The swap is a port of
`suggest_transaction` and `weigh_drop` on the same prices (a drop is weighed at his rest-of-season
price per game when the engine prices him). A board's players get that same rest-of-season price,
the Week grid's figure beside each (`season_prices`): his expected points over his team's nights
from the fantasy day on, per game. A category league sends its `categories` with empty `weights` and
is priced at category value (see "A league's scoring" below).

| Route | Body | Answer |
|---|---|---|
| `POST /v1/streamers/rank` | `{mode, start, today, on_day, target_day, weights, categories, players: [{espn_id, nba_id, game_days, value, free_agent, default_position}], swap: {open_seat, drops: [{espn_id, nba_id, name, value, source, games, projected, default_position}], roster, limits, held, ratio, evidence, min_games}}` | `players` in the list's order (`projected`, `live_values`, `live_week`, `live_day`, `score`), `priced`, `swap` (`pickup`, `drop`, `drop_value`, `drop_basis`; null: no swap); `engine` (null when it has no state) |
| `POST /v1/players/season` | `{today, weights, categories, players: [nba_id], days: [date]}` | `players` in the request's order (`nba_id`, `per_game`; null: not priced; with `days`, `nights`: his expected points on each day, null on a day his team is off, before `today` or past 21 days from it, the field left out when he isn't priced), `priced`; `engine` (null when it has no state, and nobody is priced) |

`days` (at most 32, in order; step 7d) prices a stream lane's nights and Dime's roster on a day, which
the backend's Python price reader answered before. A request the backend never sends is a 400
`STREAM_BAD_REQUEST`, which the backend shows as an error (step 7c). Logs: `streamers_rank` (`ms`, `waited_ms`, players, projected, swapped), `players_season`
(`ms`, `waited_ms`, players, projected). **Parity** (`fantasy/tests/stream.rs`): 600 seeded matchups
(calendar days that now and then differ from the engine's nights, unpriced and waived free agents,
position limits, open and full rosters, drops with and without their evidence) priced by the
backend's own `StreamerService._price` and swapped by its `suggest_transaction` (`gen_stream.py`);
every list, figure, pickup and drop the same, and the 32 season prices of each (19,200, two players
the engine lacks in each) the backend's `LivePrice.season.per_game`. The fixture sums a season night by
night, left to right, as the engine does: Python 3.12's `sum()` compensates and can land a cent away
on a rounding tie.

```bash
cargo test --release --test stream
```

### A league's scoring (`fantasy/src/scoring.rs`, `fantasy/src/categories.rs`)

Step 7b: every league is priced by the engine, not only points leagues without bonuses.

- **Double-doubles.** A points league that scores double-doubles or triple-doubles sends `dd` and `td`
  weights. The engine's line is an expected game, so a double-double is a chance (`scoring::tens`):
  points, rebounds, assists, steals and blocks each spread around the line as 2025-26 game logs spread
  them (`valuation`'s variance over the mean), sharing a common factor at correlation 0.35. Checked on
  1,909 games of 40 rotation players: 644 double-doubles expected against 646 played, 67
  triple-doubles against 67.
- **Category value.** A category league sends its categories. A night is worth the backend's category
  value (`services/scoring/category_value.py`) of the engine's line: its summed per-game z-score over
  the league's categories against every player the engine projects, `max(0, 25 + 5 x z_sum)`, a
  points-like scale the stored category values share. Counting categories score their count, shooting
  ones the makes beyond a pool-average shooter on the same attempts, double-double categories their
  chance. A category the line can't make (offensive rebounds, fouls) is left out.
- **Category matchups** (`categories`): the backend's `CategoryScoring.overlay` and `compare` and the
  category half of `matchup_odds`, for the what-if below.

**Parity** (`fantasy/tests/categories.rs`): without the engine a category what-if gives the backend's own
projected totals, record and `categories_chance` on the same inputs; with it, each priced night adds its
line times its chance.

### The matchup's what-if and win chance (`fantasy/src/matchup.rs`)

Step 4c: Dime's what-if (`project_matchup`) and the Home desk's guess at a win chance, for a points
league, priced by the engine. The backend sends the matchup as it reads it (the scores so far, both
rosters with each player's game days left from its calendar, our stored average and whether he counts:
off IR and not injured), the players Dime adds and the moves, each with its day and its drop (the
backend still picks a drop where Dime names none, and keeps the protected players and the words for a
refused move). The port applies the moves in day order to one roster, as `matchup_projection.apply_moves`
does, and prices every player's games the streamer list's way: each game day at the engine's expected
points when the engine prices every one of them, his stored average a game otherwise. Each side's final
is the score so far plus its counting players' points (`points_projection`), yours before and after the
moves, and the chance the matchup is won is `matchup_odds.points_chance` on those finals.

A category league (step 7b) sends its `categories`, each side's totals so far (`base`: `totals`, and
`raw` makes and attempts when the read has them) and each player's stored `line` per game. Every
counting player's games add to his side's totals: the night's line times the chance he plays it when
the engine prices every game day (a double-double as the line's chance of one), his stored line a game
otherwise; rates are made again from makes and attempts (`CategoryScoring.overlay`). The answer's
`categories` holds each category's projected totals (yours before and after the moves, the
opponent's) and both records (`compare`), and `win_chance` is the categories' races
(`matchup_odds.categories_chance`). Its points figures are then category value.

| Route | Body | Answer |
|---|---|---|
| `POST /v1/matchup/whatif` | `{start, today, last_day, weights, categories, base: [{totals, raw}, {totals, raw}], current: [yours, theirs], you, opponent, adds: [{player_id, name, value, game_days, counts, line, tonight_left}], moves: [{day, add, drop}]}` | `you` (`before`, `after`), `opponent`, `win_chance` (`before`, `after`; null with nothing scored or projected), `moves` in day order (`add`, `add_games`, `add_points`, `drop`, `drop_games`, `drop_points`), `priced`, `players`, `categories` (`rows`: `key`, `you_before`, `you_after`, `opponent`; `before`, `after`: `wins`, `losses`, `ties`; null in a points league); `engine` (null when it has no state: everyone at his stored average) |

A request the backend never sends (a drop of a player not on the roster that day, an add already on it)
is a 400 `MATCHUP_BAD_REQUEST`, which the backend shows as an error. A player whose game on the
fantasy day is in progress sends `tonight_left`, the share of it still to play (0 to 1, off its period
and clock): that game counts for that share, its points so far being in the score (step 7d), so the
Home desk's live chance reads a game night. Log: `matchup_whatif` (`ms`,
`waited_ms`, players, projected, moves). **Parity** (`fantasy/tests/matchup.rs`): 800 seeded matchups
(moves in any order, re-adds, unmapped players, a few the backend refuses; `gen_matchup.py`). Without
the engine every figure is the backend's own `apply_moves`, `points_projection` and `points_chance` to
the cent (the win chance within 1e-6: the port's error function is an approximation within 1.5e-7);
with the case's engine (nights that now and then differ from the calendar) the same holdings priced
night by night, the games each player counts for checked against `apply_moves`.

```bash
cargo test --release --test matchup
```

### The Draft lab's board (`fantasy/src/draft.rs`, `playoffs.rs`, `fit.rs`, `congestion.rs`)

Step 5a: every number on the Draft lab's board (the backend's `DraftBoardService._build_board` with the
pool work of its `_fetch_inputs`). The backend sends one room's facts: the league's scoring and
lineup, the pool before this season's games (a projection where one exists, each player's last season
otherwise), this season's rows, what ESPN's market snapshot says of each player (rank, ADP, primary
position, lineup slots, injury flag), the dated calendar, and the room (who is drafted, by which seat,
whose pick is next, the punts, what orders the cards). The port builds the pool the way `boards.rs`
does (the blend with this season, a player nothing projects valued off this season alone, the live
projection's line and chance for every game left over both), values it on the ladder for this league
(`valuation.rs`: its format, categories or weights, size, the playoff weeks its settings name and the
drafter's playoff weight; `playoffs.rs` places the weeks and counts each team's games in them), and
then scores the room:

- **Fit** (`fit.rs`, a category league): what this roster holds in each category against the pace of
  the seats drafted so far (the draftable tier's average before three seats have picked), punts at
  zero, and each player's value to this roster.
- **Congestion** (`congestion.rs`): the roster seated on every game night the league scores (greedy
  with augmenting paths, as the backend's), and what each candidate would bench.
- **The room score**: value over replacement (the league's last starter still to be filled, lower only
  at a position whose own seats the league can't fill) + punts + injury (only where nothing projects
  his games) + congestion, one currency. It places every undrafted player the caps allow
  (`room_rank`), and the five best are the pick cards, each term with the sentence the room shows.
- **Who lasts to my next pick** (`availability`): likely, a toss-up or gone. Before the season the
  crowd's ADP says when he goes (ESPN's rank without one), half a round either way being a toss-up. In
  season ADP is still October's and the room drafts off ESPN's list of the morning, so he goes when
  everyone left and ranked above him has (`rank`). He is likely to last from three picks after mine
  on, and gone from three picks before it, or a quarter of its number: set on a ten-team ESPN draft held
  on 2026-12-31.

**Another sport's draft** (`sport`) asks the same of its own model. Nothing is sent of its players but ESPN's market facts:
their seasons come from `sport::Source::seasons`, and a sport or a season that has none is a 503 (`DRAFT_NO_PRICES`). What is different in baseball:

- **Hitters and pitchers are valued apart** (`valuation.rs`, `value_kinds`): each kind has its own categories and its own
  cohort, as many of a league's roster spots as it has of the starting slots. One who is both is measured among the kind that
  leaves him further over his last starter, with what he does as the other on top. A pitcher either starts or saves games, and three rankings swing
  from a cohort of the one to a cohort of the other (setup men came out as first-round picks), so theirs is everybody who was
  in it over forty rankings, as often as he was.
- **Every slot has a level of its own** (`scarcity.rs`): no slot takes everybody, and the eleventh catcher is worth far less
  than the eleventh first baseman, who can still be somebody's UTIL. The players are seated in all the league's lineups at
  once, best first, and a slot's level is the best one left over who could play there, himself or by moving others over.
  A player counts over the lowest level among his slots (`over`), and the big board is in that order.
- **A pitcher has no congestion**: he takes his turn. A hitter plays every day, so one more than the lineup takes costs his.
- **A team is named twice on a day it plays two games**, and both count as his.
- **A season is told as its totals** in a category league, and the index behind `value` may go below zero.

In season (`first_day`) the route reads the live projection off the engine's state in process
(`draft::live_from`): its rows when the state is this season's and no more than two days older than
the board's day, else the board stands on the blend, as it always did on a morning with no projection.
Before opening night a basketball request carries every fact and the route answers with the engine off. Another sport's
board needs its state on any day.

| Route | Body | Answer |
|---|---|---|
| `POST /v1/draft/board` | `{sport, season, first_day, calendar: [{number, start, days: [[teams]]}], league: {format, weights, position_weights, default_weights, categories, league_size, rounds, roster_slots, position_limits, provider, matchup_periods, playoff_weight}, players: [{player_id, line, source, projected_gp, fpts_avg, dd_rate, td_rate, team}], season_rows: [{player_id, gp, line, fpts_avg, team}], people: [{player_id, current_team, coarse, in_market, rank, adp, primary, slots, injury}], live_injury, room: {my_slot, punts, rank_source, has_market, front, my_next_pick, picked, mine, seats}}` | `players` in big-board order (`cv_rank`, `available`, `value`, `season_value`, `over` (not in basketball), `value_source`, `team`, `season_games`, `playoff`, `fit_value`, `fit_rank`, `availability`, `cap_blocked`, `room_rank`, `room_score`, `injury_status`, the category fields, `live_parts`), `market_only` (ranked players nothing values), `recommendations` (the cards: every term and its sentence, the reason without his name), `fit`, `congestion`, `playoffs`, `in_season`, `counts`; `engine` (null unless its rows priced the board) |

The backend keeps the reads, names and ESPN ids, ESPN's ranks and the stored boards' moves, the
reason beside a rank (read from `live_parts`) and the order of the rows. A request it never sends is
a 400 `DRAFT_BAD_REQUEST`; an in-season board with no engine state at all is a 503. On either, or
with this service away, the backend shows an error: step 5d deleted its own Python board. Log:
`draft_board` (`ms`, `waited_ms`, players, valued, the state's version). **Parity**
(`fantasy/tests/draft.rs`): seven made-up rooms that were run through the backend's own
`_fetch_inputs` and `_build_board` with their reads swapped for the facts (`gen_draft.py`): points,
categories with punts and roto; before opening night, on the blend and on the live projection; ESPN,
Yahoo, a league that never synced and no league at all. Every player in the same place on the big
board and in the room, every number the same, every card's sentences word for word; the request in
each fixture is the one the backend's own `request_of` built. `optimizer/tests/draft.rs` runs the
route against a morning the engine built. **The rules by hand** (`fantasy/tests/draft_rules.rs`): a
room of six players small enough to work with a pencil, for what the fixtures pin without
explaining (`baseball_draft.rs` is baseball's): the league's formula over a line and his games, the replacement level (the first player
past the league's starters, which doesn't fall as they are drafted), the caps (ESPN's primary
position when the whole roster has one, coarse groups otherwise), the bands at my next pick (in season
only here: the fixtures' Python read ADP then too), what a pick card adds up to, the injury discount
charged once, this season's games against the prior's ten, and a punt as a term of its own.

```bash
cargo test --release --test draft --test draft_rules
```

**The Draft lab's and the stats rankings' fixtures are frozen.** They are whole answers the
backend's Python gave, and step 5d deleted that Python (the board, the recap, the mock seats'
picker, the category scorer); backend commit `fa0fdd3` is the last that has it, and its own tests
of those rules stay readable there (`git show fa0fdd3:tests/unit/test_draft_board_service.py`).
`gen_draft.py` and `gen_stats.py` run only against a checkout of that commit:

```bash
git -C ../../backend worktree add /tmp/backend-fa0fdd3 fa0fdd3     # from fantasy/, the backend's virtualenv
BACKEND=/tmp/backend-fa0fdd3 python tests/fixtures/gen_draft.py    # the same cases again, nothing new
```

So the fixtures pin these answers as the Python gave them and nothing makes new cases. A rule changed
on purpose from here on is stated by hand (as in `draft_rules.rs`), and the fixture cases it moves are
dropped or re-recorded in the same change.

### The draft recap and the mock seats (`fantasy/src/recap.rs`, `mock.rs`)

Step 5b: the rest of the Draft lab's arithmetic, over the board's own ladder (`draft::build_pool`), so
a recap, a mock and their room can never disagree about what a player is worth.

- **The recap** (the backend's `draft_recap.build_recap` over `DraftBoardService.rank_pool`). The
  backend sends the room's board facts as it does for the board, each ranked player's auction value
  added, and the picks as recorded. For a room drafted in season `rank` and the auction value are those
  of the day it was drafted. The port prices every pick against our board and against ESPN's
  (its value over the player ranked at that pick number; in an auction, ESPN's value over the bid),
  grades each seat A to F on the sum of one quantity (`graded_by`: whose board grades is the
  backend's rule, sent as `grade_basis`), and projects where the drafted rosters would finish: each
  seat's z-sum by category ranked into roto points with the head-to-head line they imply, or season
  value in a points league. Ties share the average of the positions they occupy. A pick nothing
  values is carried unscored, never dropped or charged as a loss. Where the board goes by `over`, so
  does a pick's `value`.
- **The mock seats** (the backend's `draft_mock_service.simulate`). The backend sends the turns to play
  (it owns the draft's geometry: whose pick each number is, which are spent, where my next turn is),
  what each seat holds, the caps, and the queue: the market's (`candidates`, by ADP else ESPN's rank,
  in season by ESPN's rank that morning), or with no market snapshot the room's board facts, which the
  port ranks itself. Each seat takes one of the top five names its caps allow, by one draw per pick.
  In a sport where no slot takes everybody it passes over whom its lineup (`roster_slots`) and bench
  have no spot for, while there is anybody else: a baseball team would end without a catcher.
  **The draw is the Python's own**: the first `random()` of CPython's Mersenne Twister seeded with the
  64-bit BLAKE2b digest of `"court-vision/draft-mock/v1:{session}:{pick}"`, the reach weights summed as
  Python sums them. So advancing turn by turn makes the draft one call makes, and a mock drafted before
  this module replays pick for pick. A run stops, and says so, where every player left would break the
  caps of the seat on the clock, or the queue runs out.

| Route | Body | Answer |
|---|---|---|
| `POST /v1/draft/recap` | `{board: <the board's request, people[].auction added>, picks: [{overall_pick, slot, by_me, player_id, espn_team_id, bid}], draft_type, grade_basis: cv \| espn}` | `picks` in pick order (`team`, `value`, `cv_rank`, `market_rank`, `adp`, `surplus_cv`, `surplus_market`, `value_over_slot`, `market_value`, `surplus_espn`, `market_value_over_slot`, `market_value_over_bid`), `seats` (totals, `grade`, `position`, best and worst pick), `standings`, `graded_by`, `unscored`, `unattributed`, `live_as_of`; `engine` |
| `POST /v1/draft/mock` | `{sport, session_id, turns: [{overall_pick, seat}], seats: {seat: [player ids]}, position_limits, roster_slots, drafted, people: [{player_id, primary, coarse, slots}], candidates: [{player_id, order_key}] \| null, board: <the board's request, sent with no candidates>}` | `picks: [{overall_pick, player_id}]`, `stopped: {at, reason: cap_blocked \| pool_exhausted, seat}` (null when every turn was played), `by_value`, `live_as_of`; `engine` |

The backend keeps the reads, the names, the picks' own columns, the rule about whose board grades a
room, the draft's geometry and the writes: a mock's picks are decided outside any transaction and
written in one that first checks the room is still as it was read. Only a question that ranks a board
held in season, or another sport's on any day, reads the engine's state (a recap; a mock with no
market), and with no state it answers 503. On a 503, a 400 `DRAFT_BAD_REQUEST` or an answer it can't lay out, the backend
shows an error, and a mock room's seats make no pick: step 5d deleted its own Python recap and
picker. Logs: `draft_recap` (picks, seats, unscored, `graded_by`), `draft_mock` (session, turns,
picks, why it stopped, `by_value`). **Parity** (`fantasy/tests/recap.rs`, `mock.rs`; frozen, as the
board's): six drafted rooms that were run through the backend's own `DraftRecapService._build`
(graded on each of the four quantities; snake and auction; points, categories and roto; with and
without a market; in season on the live projection; no pick made) and eighteen advances through
`simulate` (the market's queue to the end and turn by turn in two rooms, keepers, seats at their
caps, a queue that runs out, our own board before and in season). Every pick's numbers, every seat
and standing the same; every mock pick the same player. `optimizer/tests/draft.rs` runs both routes.

```bash
cargo test --release --test recap --test mock
```

### The stats rankings' category scores (`fantasy/src/stats.rs`)

Step 5c: the z-scores behind every category number the backend still worked out itself, as one
stateless question. Three readers ask it: the stats rankings (Scout's stats boards and a league's own
rankings), a category league's recent value on the streamer list, and Dime's stream plans, which
lean the value toward the categories a matchup is close in.

- **The scores** (the backend's `category_rank.compute_category_scores`). A counting category is
  z-scored on its per-game value; a rate on impact, the extra makes per game over a pool-average
  shooter at the player's own volume, the pool's rate being all makes over all attempts. More is
  always better once signed (turnovers turned over), a pool with no spread scores 0, the score is the
  sum, and the rows come back ranked by it (equal scores by the `tiebreak` sent, fantasy points per
  game, then in the order sent).
- **The value** (`category_value.category_value`): the score on a fantasy-points-like scale,
  `max(0, 25 + 5 * score)`.
- **The matchup weighting** (`stream_value.matchup_weights`, `weighted_category_value`): each counting
  category weighed `1 / (1 + (margin / swing)^2)`, the swing two pool standard deviations of the stat
  per game over the games a streamed spot plays. Those are the `weights` the answer carries, each
  category's own (1 at a dead heat, 1/2 at one swing; they need not sum to anything). Only inside
  `matchup_value` are they scaled to sum to the number of categories, and the z-scores weighed so.

| Route | Body | Answer |
|---|---|---|
| `POST /v1/stats/categories` | `{categories: [{key, higher_is_better, numerator, denominator}], rows: [{id, line: {stat: per game}, tiebreak}], matchup: {margins: [{key, you, opp}], games} \| absent}` | `rows` best first (`id`, `values` as shown: a count to 2 decimals, a rate to 4 or null with no attempts; `z`, `score`, `value`, `matchup_value` or null), `weights: [{key, margin, weight}]` or null |

It reads nothing but the request: no engine state, and the answer carries no `engine`. The backend
keeps the reads (a rolling window's lines, the season's, last season's before a window has games),
the games-played cut, names and the layout. A request it never sends (a stat no line carries, half a
rate, a player or a category twice, a line with a stat under another name, a key longer than any
category's, a figure larger than any stat, total or count of games, a rate over next to no
attempts, a matchup over a rate or without every category's margin) is
a 400 `STATS_BAD_REQUEST`; on that, or with the service away, the backend shows an error: step 5d
deleted its own Python scorer. Log: `stats_categories` (`ms`, `waited_ms`, players). **Parity**
(`fantasy/tests/stats.rs`; frozen, as the Draft lab's): 21 made-up cases that were run through the
backend's own Python (`gen_stats.py`).
Thirteen pools scored: the nine categories and odd sets of them, pools of none, one, two and five
hundred, lines to one decimal and lines with every decimal a division leaves, a category with no
spread and a rate nobody attempts, a direction flipped, equal scores. Eight matchups weighed, from a
dead heat everywhere to every category long decided, one with no games left. Every figure the same,
every row in the same place; the request in each fixture is the one the backend's own `request_of`
built. `optimizer/tests/stats.rs` runs the route.

```bash
cargo test --release --test stats
```

### The Week desk (`fantasy/src/desk/`, on `fantasy/src/week/`)

The desk in one answer, so the browser only draws it. The browser keeps the user's `choices` (staged
moves by day, the days autoslot planned, staged drops, the add in the tray) and sends them with every
ask; a press goes beside them as an `act`, and the answer carries the choices it leaves.

- **A press** (`choices.rs`): a swap's other half, the moves a drop takes back, a planned week held
  against an earlier day's edit, today's moves staged together, what a send leaves.
- **What is drawn** (`view.rs`): the week with everything staged on it and what is previewed, every
  move of every open day with its gain (so a drag shows its answer with no wait), why a player can't be
  dropped or streamed, the tray a day at a time with what stops a send, the lanes, the race and the
  matchup.
- **The market** (`pool.rs`): the free agents ranked by what each adds to the week or a day, everyone
  one of them could replace, or everyone who could take a roster player's place.

| Route | Body | Answer |
|---|---|---|
| `POST /v1/desk` | `{week: <the facts of /v1/week>, desk: {now, finished, sample, free_agents, schedules, lanes, pickups, protected, adds, moves, history}, choices: {staged, held, drops, add, mode, view_day}, act: {do: move \| unmove \| clear \| row \| unrow \| rows \| autoslot \| drop \| undrop \| add \| sent \| reset, …} \| null, look: {add, lane, matchup, stats}}` | `choices`, `changed`, `source`, `grid`, `previewed`, `gains`, `moves` (day, player, places), `roster`, `tray`, `blocked`, `rows`, `lanes`, `adds`, `race`, `matchup`, `stats`, `addsFrom`, `firstTip` |
| `POST /v1/desk/pool` | `{week, desk, choices, pool: [free agents], ask: {ask: week \| day \| drops \| replace, …}}` | `day`, `room`, `open`, `priced`, `rows` (best first: `worth`, `strip`, `best`), `drops` |

**Two numbers for a game to come** (`week/worth.rs`). A league that sends what it pays (`weights`, or its `categories`) has
the sport's model asked of every game left on both sides, and each says the chance that he plays it (`chance`) beside his
points if he does (`ifPlays`, on a cell and on a matchup's `game`; in a category league `expected` is his line if he plays).
That is what a player's own row is for. What adds up or compares goes by the two together, as before: `value`, `fpts`, a
day's and the week's totals, every gain, autoslot. Your players count at their boards' prices, and the opponent's, who are on
no board of ours, at the model's own, so both sides count chances alike. Once he is in a game, he plays it: what is left of it
counts whole. Without the model there are only the boards' prices.

In baseball the desk knows **who pitches** (`week/worth.rs`). A league there sends what it pays (`weights`, or its
`categories`), and each player has what his model says of each day, where basketball's boards say one number a game:

- A starter's day is worth his start times the chance that he makes it (`starts` on a cell, 0.9 and up once ESPN names
  him). Under one in twenty it isn't his day: his cell `rests`, and a better use of the spot is free to take it.
- Starts over the league's limit count for nothing: `best_use` says which are made, and the others are tagged `LIMIT`.
  The grid carries where each side is headed (`limit`), and the innings a league asks for (`minimum`).
- Autoslot fills each day with the best of who plays it, hitters and pitchers each in their own slots, and one who is both
  in the slot where the lineup gets the most from it. Whoever is in the lineup stays unless the change adds 0.05: a dozen
  hitters are worth about the same. A later day you set yourself stands as you left it when it saves a start for another.
- What a pickup adds goes by the same days, on the desk, in the tray and in the market (`Desk::modeled`). How many games
  he has left is still counted in games.

Over a real week of 2026 (14 teams of a public league, July 1 to 5), those it called 50 to 80% likely to start did 65% of
the time, those at 20 to 50% did 29%, and 2 of the 289 it had resting did.

Nothing here reads a clock, and only what the days hold is read from the engine's state. An ask that names a day the week doesn't
have answers 422 `WEEK_BAD_ASK`. **Parity** (`fantasy/tests/desk_parity.rs`): random weeks with random
choices, presses and searches, each answered by the browser's own functions (`fixtures/gen_desk.ts`).

```bash
cargo test --release --test desk --test desk_parity
```

---

# The Go lineup generator (retired)

Everything below describes the Go service that ran here until 2026-11. Its code is kept as it was, unbuilt,
and nothing calls it: the root `Dockerfile` now builds the optimizer, so its Docker instructions no longer
apply.

## Tech Stack

- **Language**: Go 1.22+
- **HTTP**: `net/http` standard library — no external framework, no third-party modules
- **Concurrency**: `sync.WaitGroup` + goroutines for parallel population evolution
- **Data**: Static NBA schedule JSON bundled into the image and loaded once at startup
- **Container**: Multi-stage Docker build (`golang:1.22.4` builder → `scratch` final image)

---

## Repository Structure

```
features/
├── main.go                        # Stub entry point (imports commented out)
├── go.mod                         # Root module (module: features, go 1.22.4)
├── Dockerfile                     # Builds and runs lineup-generation/v2
└── lineup-generation/
    ├── v2/                        # Production service
    │   ├── v2.go                  # Entry point, HTTP handlers, OptimizeStreaming()
    │   ├── v2_test.go             # Handler tests (httptest)
    │   ├── go.mod                 # module v2
    │   ├── data/                  # Schedule loader (LoadSchedule, HasWeek, WeekCount), Player types
    │   ├── population/            # EvolutionManager, Chromosome, Gene
    │   ├── team/                  # BaseTeam (pre-computed slotting metadata)
    │   ├── utils/                 # ReqBody, Response, Bench, helpers
    │   ├── resources/             # Mock JSON fixtures used by tests
    │   ├── static/                # Season schedule JSON files (schedule26-27.json, ...)
    │   ├── testutil/              # Resolves fixture/schedule paths relative to the source tree
    │   └── tests/                 # Unit tests for data, team and population packages
    └── v3/                        # Empty stub reserved for a future rewrite; nothing runs here
```

**v2 is the version deployed in production** (see `Dockerfile`).

---

## Setup & Running

### Prerequisites

- Go 1.22 or later (`go version`)

### Run locally

```bash
cd features/lineup-generation/v2
go run .
# Loaded schedule ./static/schedule26-27.json (24 weeks)
# Server started on :8080
```

The server reads the schedule once at startup and **exits immediately if it cannot** (missing file, malformed JSON, or no weeks). Point it at a different file with `SCHEDULE_FILE`:

```bash
SCHEDULE_FILE=./static/schedule25-26.json go run .
```

| Variable | Default | Description |
|---|---|---|
| `SCHEDULE_FILE` | `./static/schedule26-27.json` (`/app/static/schedule26-27.json` in Docker) | Path of the season schedule JSON to load |

### Build and run with Docker

The `Dockerfile` at the repo root builds v2:

```bash
# From features/
docker build -t cv-features .
docker run -p 8080:8080 cv-features
curl localhost:8080/healthz
```

The image is `scratch`-based and contains only the compiled binary, CA certificates, and the whole `static/` directory. A season rollover therefore only needs the new schedule file committed under `static/` and the `SCHEDULE_FILE` default (in `v2.go` and the `Dockerfile`) bumped — or the variable overridden on the Railway service.

---

## API

### `GET /healthz`

Liveness check that also reports which schedule the process loaded, so a deploy with a missing or stale schedule is visible from the health check rather than from empty lineup plans.

```json
{ "status": "ok", "schedule_file": "/app/static/schedule26-27.json", "weeks": 24 }
```

### `POST /generate-lineup`

Accepts roster and free agent data pre-fetched by the backend and returns an optimized day-by-day lineup plan for the requested fantasy week.

#### Request body

```json
{
  "roster_data": [
    {
      "name": "Giannis Antetokounmpo",
      "avg_points": 65.2,
      "team": "MIL",
      "valid_positions": ["PF", "C", "F", "UT1", "UT2", "UT3"],
      "injured": false
    }
  ],
  "free_agent_data": [
    {
      "name": "Isaiah Hartenstein",
      "avg_points": 28.4,
      "team": "OKC",
      "valid_positions": ["C", "UT1", "UT2", "UT3"],
      "injured": false
    }
  ],
  "streaming_slots": 3,
  "week": 20
}
```

| Field | Type | Description |
|---|---|---|
| `roster_data` | `[]Player` | All players currently on the manager's roster |
| `free_agent_data` | `[]Player` | Available free agents to consider adding |
| `streaming_slots` | `int` | How many roster spots to treat as streamable. The N lowest-`avg_points` healthy roster players are the initial streamers; everyone else is a core starter who is never dropped |
| `week` | `int` | Fantasy week number (1-indexed) in the loaded schedule. Must satisfy `1 <= week <= weeks` from `/healthz` |

`Player` fields: `name` (string, unique key), `avg_points` (float, the scalar being maximised), `team` (NBA tricode matching the schedule file), `valid_positions` (ordered most-restrictive-first from `PG, SG, SF, PF, C, G, F, UT1, UT2, UT3`), `injured` (bool; injured roster players are ignored, injured free agents are never picked up).

**Category leagues.** The optimizer is a scalar maximiser and has no notion of categories. For H2H-category leagues the backend computes a non-negative "category value" per player and sends it as `avg_points`; nothing in this service changes. A true multi-category objective belongs to a future rewrite.

#### Response body

```json
{
  "Lineup": [
    {
      "Day": 0,
      "Additions": [ { "Name": "Isaiah Hartenstein", "AvgPoints": 28.4, "Team": "OKC" } ],
      "Removals":  [ { "Name": "Vince Williams Jr.", "AvgPoints": 22.3, "Team": "MEM" } ],
      "Roster": {
        "PG": { "Name": "...", "AvgPoints": 45.1, "Team": "OKC" },
        "C":  { "Name": "Isaiah Hartenstein", "AvgPoints": 28.4, "Team": "OKC" }
      }
    }
  ],
  "Improvement": 42,
  "Timestamp": "3/9/2026 7:14PM",
  "Week": 20,
  "StreamingSlots": 3
}
```

| Field | Type | Description |
|---|---|---|
| `Lineup` | `[]SlimGene` | One entry per day of the week's game span (`Day` is 0-indexed). `Roster` maps position → player for everyone who plays that day; `Additions`/`Removals` are the transactions made that morning |
| `Improvement` | `int` | Projected gain over making no streaming moves at all |
| `Timestamp` | `string` | Server time when the response was generated |
| `Week` | `int` | Echo of the requested week |
| `StreamingSlots` | `int` | Echo of the requested streaming slots |

Response keys are PascalCase (Go field names; the response structs have no JSON tags).

#### Errors

| Status | Body | When |
|---|---|---|
| `400` | `Failed to decode request body` (text) | Request is not valid JSON for the shape above |
| `400` | `{"error": "unknown week", "week": 99, "weeks": 24}` | `week` is not in the loaded schedule. Without this check the optimizer would treat the week as a zero-day span and return an empty plan |
| `500` | `Failed to encode response` (text) | Should not happen |

CORS headers are set to `*` on all `/generate-lineup` responses and `OPTIONS` preflights are answered, so the service can be called without a proxy.

> **Note**: the retired v1 used a different endpoint path (`POST /optimize/`) and accepted ESPN league credentials to fetch player data itself. v2 deliberately does not: the caller (the backend) supplies `roster_data` and `free_agent_data`, so no league credentials ever reach this service.

---

## Algorithm Overview

The problem: given a roster with core players and `streaming_slots` streamable spots, and a pool of free agents, find the sequence of daily add/drop transactions that maximises total `avg_points` across the week's active lineups, subject to the weekly acquisition limit (one per day of the game span).

### Pre-computation: Optimal Slotting (`BaseTeam`)

Before any optimization runs, the service determines the **optimal position assignment** for core players for each day of the week:

1. Filter injured players out of the roster.
2. Sort the healthy roster by `avg_points`; the bottom `streaming_slots` players are the initial streamers, the rest are core.
3. For each day in the week's game span, collect which core players are playing (using the schedule JSON).
4. Run a **recursive backtracking** search (`FitPlayers`) that assigns players to roster slots most-restrictive-first (`PG → SG → SF → PF → G → F → C → UT1 → UT2 → UT3 → BE1 → BE2 → BE3`), leaving the maximum number of flexible slots open.
5. The open slots per day (`UnusedPositions`) are what streamers and pickups can fill.

### Parallel Dual-population Genetic Algorithm

1. **Initialization**: Two independent populations of 20 chromosomes are created concurrently. A chromosome is one gene per day; each gene holds that day's streamer roster, bench, additions and drops.
2. **Parallel evolution**: Both populations evolve for 10 generations simultaneously via `sync.WaitGroup`.
3. **Merge**: The two populations are combined (40 chromosomes) and evolved for another 10 generations.
4. **Selection**: The fittest chromosome whose total acquisitions respect the weekly limit is returned; core players are added back into its daily rosters.

Each generation applies:
- **Roulette-wheel selection** (parent 1) — fitness-proportional, with a power-law probability curve.
- **Tournament selection** (parent 2) — 3 tournaments of 5, picking the runner-up.
- **Crossover**: new players from each parent's daily transactions are sampled and inserted into the child.
- **Mutation** (20% probability): random add/drop perturbations on individual days.
- **Elitism**: the best chromosome from each generation is carried forward unchanged.

Fitness is the sum of `avg_points` over every rostered player on every day, scaled down by `1.3^(excess)` when acquisitions exceed the game span. Dropped players carry a short cooldown before they can be re-added.

### Schedule Data

Game schedules are static JSON files under `lineup-generation/v2/static/` (one per season, e.g. `schedule26-27.json`) with the structure:

```json
{
  "schedule": {
    "1": {
      "startDate": "10/20/2026",
      "endDate": "10/25/2026",
      "gameSpan": 6,
      "games": {
        "OKC": { "0": true, "2": true, "4": true },
        "LAL": { "0": true, "3": true, "5": true }
      }
    },
    "2": { "...": "..." }
  }
}
```

- Keys of `schedule` are fantasy week numbers as strings, numbered `1..N` (24 weeks in a normal season).
- `gameSpan` is the number of days in the week — 7 normally, 6 for the opening week, and 14 for the week that absorbs the All-Star break.
- `games` maps an NBA team tricode to the set of 0-indexed day offsets within the week on which that team plays. Only days with a game are present.

The file is regenerated every season by `backend/scripts/build_season_calendar.py --season {YYYY-YY} --fetch --check`, which writes it straight into `lineup-generation/v2/static/` (along with `backend/static` and `data-platform/static`). Commit it under `static/`, then bump the `SCHEDULE_FILE` default in `v2.go` and the `Dockerfile`. See `docs/SEASON_ROLLOVER.md` for the full rollover. The server will refuse to start on a missing file and `/healthz` reports which file is loaded.

---

## Running Tests

```bash
cd features/lineup-generation/v2
go test ./...          # everything, including the full genetic algorithm through the HTTP handler
go test -short ./...   # skips the end-to-end optimizer run
```

Paths to fixtures and schedules are resolved relative to the source tree (`testutil.RepoPath`), so the suite runs from any checkout. Tests load the newest schedule present under `static/` and derive week counts and game spans from it rather than hardcoding them, so they keep passing across season rollovers.

The suite covers:
- `tests/schedule_test.go` — schedule shape, `HasWeek`/`WeekCount`, and `LoadSchedule` errors (missing file, malformed JSON, no weeks) without clobbering a loaded schedule.
- `tests/base_team_test.go` — optimal slotting, unused positions, and streamer selection.
- `tests/gene_test.go`, `tests/chromosome_test.go` — streamer slotting, free agent insertion, chromosome bookkeeping invariants, and the slimmed response.
- `tests/population_test.go` — population initialization and evolution invariants.
- `v2_test.go` — `/healthz`, the `400` for unknown weeks, CORS preflight, and a full week-1 plan whose day count equals the week's game span.

---

## How It Fits Into Court Vision

```
Frontend (Next.js)
    │  POST /v1/lineup/generate  (with Clerk JWT)
    ▼
Backend (FastAPI, port 8000)
    │  Fetches roster + free agents from DB / ESPN / Yahoo
    │  POST /generate-lineup  (no auth; FEATURES_SERVER_ENDPOINT)
    ▼
Features Service (Go, port 8080)
    │  Runs genetic algorithm
    │  Returns optimized week plan
    ▼
Backend  →  Frontend
```

The backend acts as a proxy and data provider: it resolves roster data and free agent lists (and, for category leagues, computes the per-player value it sends as `avg_points`), then forwards them to this service. The features service is stateless — every request is self-contained. The relevant backend code is `backend/services/lineup_service.py` and `backend/services/optimize_service.py`.

In the frontend, lineup generation is triggered from the `/lineup-generation` page and the analytics terminal's `lineup-optimizer` panel.

---

## Version History

| Version | Algorithm | ESPN fetch | Endpoint | Status |
|---|---|---|---|---|
| v1 | Single-population GA, 75 chromosomes, 25 generations | Yes (direct ESPN API call per request) | `POST /optimize/` | Removed — recover from git history if ever needed |
| v2 | Dual-population GA, 2×20 chromosomes, 30 generations, concurrent | No (caller supplies data) | `POST /generate-lineup` | **Production** |
| v3 | — | — | — | Empty stub; a future rewrite may replace the scalar objective with a category-aware one |
