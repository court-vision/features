//! The shell end to end: keys in, a terminal model's screen out, and the calls it made of its host.

use serde_json::{json, Value};

use super::data::WorldIn;
use super::testing::Term;
use super::{Failure, Init};

fn world() -> WorldIn {
    serde_json::from_value(json!({
        "teams": [{ "id": 7, "name": "Paint Beasts", "note": "League of Ours" }, { "id": 9, "name": "Minomjep" }],
        "signedIn": true,
        "user": "u1",
        "page": { "label": "Week · Paint Beasts", "team": 7, "pending": false },
    }))
    .unwrap()
}

fn player(name: &str, nba: i64, espn: i64, r#where: &str) -> Value {
    json!({ "name": name, "team": "SAS", "pos": "C", "nbaId": nba, "espnId": espn, "where": r#where })
}

fn week() -> Value {
    json!({
        "teamId": 7,
        "label": "Paint Beasts · week 10",
        "period": 10,
        "range": "Dec 21 – 27",
        "you": { "name": "Paint Beasts", "now": 412.5 },
        "opp": { "name": "Lvl. 9 Ogres", "now": 398.0 },
        "projected": { "you": 1034.5, "opp": 990.25 },
        "days": [
            { "key": "mon", "label": "Mon 12/21", "index": 0, "today": false, "date": "2026-12-21", "kind": "past", "starts": 0,
              "you": { "actual": 201.5 }, "opp": { "actual": 190.0 }, "lineup": [] },
            { "key": "tue", "label": "Tue 12/22", "index": 1, "today": true, "date": "2026-12-22", "kind": "today", "starts": 7,
              "you": { "actual": 211.0, "projected": 230.0 }, "opp": { "actual": 208.0, "projected": 220.0 },
              "dime": "Paint Beasts, week 10, Tue 12/22",
              "lineup": [
                { "slot": "C", "active": true, "player": { "name": "Victor Wembanyama", "nbaId": 1641705, "espnId": 5104157 },
                  "game": { "state": "live", "text": "v LAL 3rd 4:12" }, "value": 41.5, "played": true, "notes": [] },
                { "slot": "G", "active": true },
                { "slot": "BE", "active": false, "player": { "name": "Tyrese Maxey", "nbaId": 1630178, "espnId": 4431678 },
                  "game": { "state": "pre", "text": "@BOS 7:30P" }, "value": 38.0, "played": false, "notes": ["dtd"] }
              ] }
        ],
        "players": [
            player("Victor Wembanyama", 1641705, 5104157, "roster"),
            player("Tyrese Maxey", 1630178, 4431678, "roster"),
            player("Derrick White", 1628401, 3078576, "opp"),
        ],
        "marketReady": false,
        "tonight": [],
        "dime": "Paint Beasts, week 10",
    })
}

fn term() -> Term {
    let mut t = Term::new();
    t.host.answer("week", |_| Ok(week()));
    t.host.answer("market", |_| {
        let mut w = week();
        w["marketReady"] = json!(true);
        w["players"]
            .as_array_mut()
            .unwrap()
            .push(player("Coby White", 1629632, 4395651, "fa"));
        Ok(w)
    });
    t.shell.set_world(world());
    t.flush();
    t
}

#[test]
fn starts_where_the_page_is() {
    let mut t = Term::new();
    assert!(
        t.screen()[0].starts_with("Court Vision terminal"),
        "{:?}",
        t.screen()
    );
    assert_eq!(
        t.cursor_row().1,
        "… ❯",
        "no place yet: the page is still saying where it is"
    );
    t.shell.set_world(world());
    t.flush();
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯");
    // The shell asked for the team's week, for Tab and the day folders.
    assert_eq!(t.host.calls_of("week"), vec![json!({ "teamId": 7 })]);
}

#[test]
fn types_edits_and_runs() {
    let mut t = term();
    t.keys("pw").keys("\t");
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯ pwd");
    t.keys("\r");
    let s = t.screen();
    assert_eq!(s[s.len() - 2], "/paint-beasts");
    // ↑ brings it back; ⌃U clears it; an unknown command says so.
    t.keys("\x1b[A");
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯ pwd");
    t.keys("\x15").run("nope");
    assert!(t
        .all()
        .contains("cv: command not found: nope · help lists them"));
    assert_eq!(
        t.host.calls_of("persist").last().unwrap()["history"],
        json!(["pwd", "nope"])
    );
}

#[test]
fn cd_and_ls() {
    let mut t = term();
    // What a day holds, then its lineup.
    t.run("cd tue").run("ls").run("cat lineup");
    let all = t.all();
    assert!(all.contains("/paint-beasts/week/tue ❯ ls"), "{all}");
    assert!(
        all.contains("  fa       free agents who play that day"),
        "{all}"
    );
    assert!(all.contains("Tue 12/22 · today"), "{all}");
    assert!(
        all.contains("C     Victor Wembanyama  v LAL 3rd 4:12  41.5"),
        "{all}"
    );
    assert!(all.contains("G     (open)"), "{all}");
    assert!(
        all.contains("BE    Tyrese Maxey       @BOS 7:30P      38.0  dtd"),
        "{all}"
    );
    t.run("cd ..").run("ls");
    let all = t.all();
    assert!(
        all.contains("Paint Beasts 412.5 v Lvl. 9 Ogres 398.0   week 10 · Dec 21 – 27"),
        "{all}"
    );
    assert!(all.contains("projected finish 1,034.5 v 990.3"), "{all}");
    // The team's own folder: its files, and the week as a folder.
    t.run("cd ..").run("clear").run("ls");
    let all = t.all();
    assert!(
        all.starts_with("  Paint Beasts 412.5 v Lvl. 9 Ogres")
            || all.contains("❯ ls\n  Paint Beasts 412.5 v"),
        "{all}"
    );
    for row in [
        "  roster   your players",
        "  log      the moves made",
        "  week/    its days",
    ] {
        assert!(all.contains(row), "{row}\n{all}");
    }
    t.run("cd /nowhere");
    assert!(t.all().contains("cd: no such place: /nowhere"));
    // cd moved only the prompt: the host was told, and nothing asked the page to move.
    assert!(t
        .host
        .calls_of("cwd")
        .iter()
        .any(|c| c["path"] == json!(["paint-beasts", "week", "tue"])));
    assert!(t.host.calls_of("nav").is_empty());
}

#[test]
fn cd_into_a_team_reads_its_week_for_tab() {
    let mut t = term();
    t.run("cd ~/minomjep");
    assert_eq!(
        t.host.calls_of("week").last(),
        Some(&json!({ "teamId": 9 })),
        "the prompt's new team is read, so Tab can name its players"
    );
}

#[test]
fn cat_prints_a_lineup_from_anywhere() {
    let mut t = term();
    let lineup = "C     Victor Wembanyama  v LAL 3rd 4:12  41.5";
    let head = "  Paint Beasts · Tue 12/22 · today";
    // The team the prompt is in, bare or as `.`, is today's; a day is its own.
    for line in ["cat .", "cat", "cat tue"] {
        t.run("clear").run(line);
        let s = t.screen().join("\n");
        assert!(s.contains(head) && s.contains(lineup), "{line}\n{s}");
    }
    t.run("cat mon");
    assert!(
        t.all().contains("Paint Beasts · Mon 12/21 · played"),
        "{}",
        t.all()
    );
    // From a day's folder `.` is that day, and from any place a team goes by its name.
    t.run("cd mon").run("clear").run("cat .");
    assert!(t.screen().join("\n").contains("Mon 12/21 · played"));
    t.run("cd /scout");
    for line in [
        "cat paint-beasts",
        "cat ~/paint-beasts",
        "cat paint-beasts/tue",
    ] {
        t.run("clear").run(line);
        assert!(t.screen().join("\n").contains(head), "{line}");
    }
    t.run("cat minomjep");
    assert_eq!(
        t.host.calls_of("week").last(),
        Some(&json!({ "teamId": 9 }))
    );
    assert_eq!(t.cursor_row().1, "/scout ❯", "the prompt stays");
    // Tab knows the teams from there, too.
    t.keys("cat mino").keys("\t");
    assert_eq!(t.cursor_row().1, "/scout ❯ cat ~/minomjep/");
    // Its days come next, once its week is read.
    t.keys("\x15").run("cd ~/paint-beasts/mon");
    t.keys("cat paint").keys("\t").keys("tu\t");
    assert!(
        t.cursor_row().1.ends_with("❯ cat ~/paint-beasts/tue/"),
        "{:?}",
        t.cursor_row()
    );
    t.keys("\x15").run("cd /scout");
    t.keys("\x15");
    // The day the week was on when it was last read may be over: `today` is the one it is on now.
    t.host.answer("week", |_| {
        let mut w = week();
        w["days"][0]["today"] = json!(true);
        w["days"][1]["today"] = json!(false);
        Ok(w)
    });
    t.run("clear").run("cat ~/paint-beasts/week/today");
    assert!(t.screen().join("\n").contains("Paint Beasts · Mon 12/21"));
    // What holds no lineup says so.
    t.run("cat").run("cat nobody").run("cat paint-beasts/fri");
    let all = t.all();
    for said in [
        "cat: /scout is a page of the app: nav /scout opens it",
        "cat: no such place: /nobody",
        "has no day fri this week",
    ] {
        assert!(all.contains(said), "{said}\n{all}");
    }
}

#[test]
fn cat_prints_a_file_in_its_folder() {
    let asked = |lines: &[&str]| {
        let mut t = term();
        t.host.answer("terminal", |_| Ok(Value::Null));
        for line in lines {
            t.run(line);
        }
        let said = t.host.calls_of("terminal").last().cloned();
        let said = said.unwrap_or_default();
        (
            said["teamId"].clone(),
            said["what"].clone(),
            said["query"].clone(),
            t,
        )
    };
    // The line that prints it, as typed in its folder: a team's, another team's, a day's.
    for line in ["roster", "cat roster", "cat ~/paint-beasts/roster"] {
        let (team, what, ..) = asked(&[line]);
        assert_eq!((team, what), (json!(7), json!("roster")), "{line}");
    }
    let (team, what, _, t) = asked(&["cat ~/minomjep/roster"]);
    assert_eq!((team, what), (json!(9), json!("roster")));
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯", "the prompt stays");
    for lines in [
        &["cat mon/matchup"][..],
        &["cd week", "cat mon/matchup"],
        &["cd mon", "cat matchup"],
        &["cd /scout", "cat ~/paint-beasts/week/mon/matchup"],
        &["cat matchup mon"],
    ] {
        let (_, what, query, _) = asked(lines);
        assert_eq!(
            (what, &query["day"]),
            (json!("matchup"), &json!(0)),
            "{lines:?}"
        );
    }
    // `log` is no command: its name alone prints it where it is, and nowhere else.
    assert_eq!(asked(&["log"]).1, json!("log"));
    assert!(asked(&["cd ~", "log"])
        .3
        .all()
        .contains("command not found: log"));
    // The top's news is the league's, a team's its roster's.
    assert_eq!(asked(&["cat ~/news"]).0, Value::Null);
    assert_eq!(asked(&["cat news"]).0, json!(7));
    // A file of another folder by its name: its command says what it needs from here.
    let mut t = asked(&["cd ~", "cat roster"]).3;
    assert!(t.all().contains("roster: that needs a team"), "{}", t.all());
    assert_eq!(asked(&["cat games"]).1, json!("games"));
    // A command's page in /bin is its help.
    t.run("cat /bin/swap");
    assert!(t.all().contains("two of yours trade spots"));
}

#[test]
fn tab_after_cat_offers_the_files_then_the_folders() {
    let mut t = term();
    t.keys("cat ro\t");
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯ cat roster");
    t.keys("\x15").keys("cat ~/paint-beasts/mon/f\t");
    assert_eq!(
        t.cursor_row().1,
        "/paint-beasts ❯ cat ~/paint-beasts/mon/fa"
    );
    // `lineup` has no command of its name, and its name alone prints it.
    t.keys("\x15").keys("line\t").keys("\r");
    assert!(t.all().contains("Paint Beasts · Tue 12/22 · today"));
    t.run("cd ~").keys("line\t");
    assert_eq!(t.cursor_row().1, "/ ❯ line", "nor is it anywhere else");
}

#[test]
fn a_prompt_kept_from_under_week_goes_to_the_same_team() {
    for (kept, now) in [
        (json!(["week", "minomjep"]), "/minomjep ❯"),
        (json!(["week", "minomjep", "thu"]), "/minomjep/week/thu ❯"),
        (json!(["week"]), "/ ❯"),
    ] {
        let mut t = cv(Init {
            cwd: serde_json::from_value(kept).unwrap(),
            ..Init::default()
        });
        assert_eq!(t.cursor_row().1, now);
        t.run("cd /week/paint-beasts/tue");
        assert_eq!(t.cursor_row().1, "/paint-beasts/week/tue ❯");
        t.run("cd /week");
        assert_eq!(
            t.cursor_row().1,
            "/week ❯",
            "the Week desk, gone to by name"
        );
    }
}

#[test]
fn help_is_about_where_the_prompt_is() {
    let mut t = term();
    let mut said = |line: &str| {
        t.run(line).run("clear").run("help");
        t.all()
    };
    let team = said("cd ~/paint-beasts");
    for row in [
        "  Paint Beasts · your team's files",
        "  matchup  the score, and today spot against spot",
        "  week/    its days: cd thu",
        "  your team  auto swap start bench ir add drop",
    ] {
        assert!(team.contains(row), "{row}\n{team}");
    }
    assert!(!team.contains("chmod"), "the rest is in help --all: {team}");
    let day = said("cd tue");
    assert!(
        day.contains("Paint Beasts · Tue 12/22, and what you do here is for that day"),
        "{day}"
    );
    let top = said("cd ~");
    assert!(
        top.contains("  paint-beasts/  Paint Beasts") && top.contains("  games"),
        "{top}"
    );
    assert!(!top.contains("swap"), "nothing there to swap: {top}");
    assert!(said("cd /scout").contains("/scout is a page of the app"));
    let bin = said("cd /bin");
    assert!(bin.contains("chmod") && bin.contains("swap"), "{bin}");
    t.run("help lineup");
    assert!(t
        .all()
        .contains("lineup  today's lineup, spot by spot, as cat . prints it"));
}

#[test]
fn every_command_is_listed_once() {
    use super::{cmds, files};
    let grouped: Vec<&str> = cmds::GROUPS.iter().flat_map(|(_, n)| n.to_vec()).collect();
    let printed: Vec<String> = [files::TOP, files::TEAM, files::DAY]
        .iter()
        .flat_map(|all| all.iter())
        .map(|f| f.line.split(' ').next().unwrap().to_string())
        .collect();
    for (name, ..) in cmds::TABLE {
        let times = grouped.iter().filter(|n| **n == name).count();
        // `cat` and `git log` print files too.
        let file = printed.iter().any(|p| p == name) && name != "cat";
        assert_eq!(times + usize::from(file), 1, "{name}");
    }
}

#[test]
fn cat_takes_a_team_named_as_a_desk_is() {
    let mut t = Term::new();
    t.host.answer("week", |_| Ok(week()));
    let mut w = world();
    w.teams.as_mut().unwrap()[0].name = "Scout".into();
    t.shell.set_world(w);
    t.flush();
    t.run("cd /").run("cat scout");
    assert!(t.all().contains("Scout · Tue 12/22 · today"), "{}", t.all());
    // Its folder isn't the desk's.
    assert!(t.run("ls").all().contains("scout-7/"), "{}", t.all());
    t.run("cat draft").run("cat ~");
    let all = t.all();
    assert!(all.contains("cat: /draft is a page of the app: nav /draft opens it"));
    assert!(all.contains("cat: that is a folder: ls lists what is in it"));
}

#[test]
fn nav_moves_the_page() {
    let mut t = term();
    t.run("nav /home");
    assert_eq!(
        t.host.calls_of("nav"),
        vec![json!({ "path": ["home"], "href": "/home", "teamId": null, "day": null })]
    );
    t.run("nav tue");
    assert_eq!(
        t.host.calls_of("nav")[1],
        json!({ "path": ["paint-beasts", "week", "tue"], "href": null, "teamId": 7, "day": "tue" })
    );
    // The top is the Home desk, and `/week` the Week desk.
    t.run("nav ~").run("nav /week");
    let hrefs: Vec<Value> = t.host.calls_of("nav")[2..]
        .iter()
        .map(|c| c["href"].clone())
        .collect();
    assert_eq!(hrefs, vec![json!("/home"), json!("/week")]);
    // The prompt stays where it was.
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯");
}

#[test]
fn lists_the_teams() {
    let mut t = term();
    t.host.answer("overview", |_| {
        Ok(json!({ "teams": [{ "team_id": 7, "league_name": "League of Ours", "state": "needs_you",
                     "matchup": { "your_score": 412.5, "opponent_score": 398.0, "opponent_name": "Lvl. 9 Ogres", "win_chance": 0.62 } }] }))
    });
    t.run("ls ~");
    let all = t.all();
    assert!(
        all.contains("TEAM           LEAGUE          STATE      THIS WEEK                   WIN"),
        "{all}"
    );
    assert!(
        all.contains("paint-beasts/  League of Ours  needs you  412.5 v 398.0 Lvl. 9 Ogres  62%"),
        "{all}"
    );
    assert!(all.contains("minomjep/"), "{all}");
}

#[test]
fn a_write_asks_then_sends() {
    let mut t = term();
    t.host.answer("plan", |args| {
        assert_eq!(args["op"], json!({ "kind": "swap", "a": 5104157, "b": 4431678 }));
        assert_eq!(args["day"], json!(null));
        Ok(json!({ "plan": { "id": 3, "kind": "lineup", "team": "Paint Beasts", "day": "Tue 12/22", "gain": 4.25,
            "moves": [
                { "who": { "name": "Victor Wembanyama", "nbaId": 1641705, "espnId": 5104157 }, "role": "bench", "from": "C", "to": "BE", "game": "v LAL", "proj": 41.5, "hasGame": true },
                { "who": { "name": "Tyrese Maxey", "nbaId": 1630178, "espnId": 4431678 }, "role": "start", "from": "BE", "to": "C", "game": "@BOS", "status": "day to day", "hasGame": true }
            ], "carries": "Wed–Sun" } }))
    });
    t.host.answer("send", |_| {
        Ok(json!({ "ok": true, "message": "ESPN has it", "ms": 1200 }))
    });
    t.run("swap wembanyama maxey");
    let all = t.all();
    assert!(all.contains("Paint Beasts · lineup · Tue 12/22"), "{all}");
    assert!(
        all.contains("↓  Victor Wembanyama  C → BE  v LAL  41.5 proj"),
        "{all}"
    );
    assert!(all.contains("+4.3 to your week, as projected"), "{all}");
    assert_eq!(t.cursor_row().1, "  Send to ESPN? [y/N]");
    assert!(
        t.host.calls_of("send").is_empty(),
        "nothing goes before the y"
    );
    t.run("y");
    let all = t.all();
    assert!(all.contains("Send to ESPN? [y/N] y"), "{all}");
    assert!(all.contains("✓ sent · ESPN has it · 1.2 s"), "{all}");
    assert_eq!(
        t.host.calls_of("send"),
        vec![json!({ "id": 3, "teamId": 7 })]
    );
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯");

    // Enter alone sends nothing; --dry never asks.
    t.run("swap wembanyama maxey").run("");
    assert!(t.all().contains("not sent"));
    t.run("swap wembanyama maxey --dry");
    assert!(t.all().contains("--dry · nothing sent"));
    assert_eq!(t.host.calls_of("send").len(), 1);
    assert_eq!(t.host.calls_of("forget").len(), 2);

    // A send with no answer is not called "not made": it may have gone out.
    t.host.answer("send", |_| {
        Err(Failure::new("the page's answer didn't read"))
    });
    t.run("swap wembanyama maxey -y");
    let all = t.all();
    assert!(
        all.contains("? not known · the page's answer didn't read"),
        "{all}"
    );
    assert!(!all.contains("✗ not made"), "{all}");

    // Nor is an answer that doesn't say sent or not.
    t.host.answer("send", |_| Ok(json!({ "message": "hm" })));
    t.run("clear").run("swap wembanyama maxey -y");
    let all = t.all();
    assert!(all.contains("? not known"), "{all}");
    assert!(!all.contains("✗ not made"), "{all}");
}

#[test]
fn a_write_in_a_day_the_week_lacks_is_refused() {
    // The week can't be read at first, so `cd fri` is taken on trust; the week, once read, has no
    // Friday, and the prompt settles back to the team's folder while the write reads it.
    let ready = std::rc::Rc::new(std::cell::Cell::new(false));
    let mut t = Term::new();
    let r = ready.clone();
    t.host.answer("week", move |_| {
        if r.get() {
            Ok(week())
        } else {
            Err(Failure::new("not yet"))
        }
    });
    t.host.answer("plan", |_| {
        panic!("no plan for a day the week doesn't have")
    });
    t.shell.set_world(world());
    t.flush();
    t.run("cd fri");
    assert_eq!(t.cursor_row().1, "/paint-beasts/week/fri ❯");
    ready.set(true);
    t.run("swap wembanyama maxey -y");
    let all = t.all();
    assert!(
        all.contains("paint-beasts has no day fri this week"),
        "{all}"
    );
    assert!(t.host.calls_of("plan").is_empty());
}

#[test]
fn a_write_names_its_players() {
    let mut t = term();
    t.run("swap maxey white");
    assert!(
        t.all()
            .contains("swap: couldn't find two players in \"maxey white\""),
        "{}",
        t.all()
    );
    t.run("start");
    assert!(t.all().contains("start: name a player"));
    t.run("bench wemby --now");
    assert!(t
        .all()
        .contains("bench: no flag --now: the flags are -y, --yes and --dry"));
    t.run("cd ~").run("drop maxey");
    assert!(t
        .all()
        .contains("drop: cd into one of your teams first: cd ~/<team>"));
    assert!(t.host.calls_of("plan").is_empty());
}

#[test]
fn an_add_reads_the_free_agents() {
    let mut t = term();
    t.host.answer("plan", |args| {
        assert_eq!(
            args["op"],
            json!({ "kind": "add", "fa": 4395651, "drop": 4431678, "bench": false, "claim": false })
        );
        Err(Failure::new("you have no adds left this matchup"))
    });
    t.run("add coby drop maxey -y");
    let all = t.all();
    assert_eq!(t.host.calls_of("market").len(), 1, "{all}");
    assert!(
        all.contains("add: you have no adds left this matchup"),
        "{all}"
    );
}

#[test]
fn a_scheduled_add_says_who_sits_and_a_flag_keeps_him_on_the_bench() {
    let mut t = term();
    t.host.answer("plan", |args| {
        let bench = args["op"]["bench"].as_bool().unwrap();
        // Dropping Maxey leaves a full lineup where nobody without a game can sit for him.
        let choice = args["op"]["drop"].is_null();
        let who =
            |name: &str, id: i64| json!({ "who": { "name": name, "nbaId": null, "espnId": id } });
        Ok(json!({ "plan": { "id": 9, "kind": "add", "team": "Paint Beasts", "day": "Thu 12/24", "scheduled": true,
            "add": who("Coby White", 4395651), "games": 2, "gain": 12.5, "choice": choice,
            "over": if choice { who("Tyrese Maxey", 4431678) } else { json!(null) },
            "benched": bench || !choice } }))
    });
    t.run("add coby --dry");
    let all = t.all();
    let starts = "he starts over Tyrese Maxey, who has no game that day";
    assert!(
        all.contains(starts) && all.contains("add --bench … puts him on your bench instead"),
        "{all}"
    );
    t.run("clear").run("add coby --bench --dry");
    let all = t.all();
    assert!(
        all.contains("he joins your bench, and nobody sits for him") && !all.contains(starts),
        "{all}"
    );
    t.run("clear").run("add coby drop maxey --dry");
    let all = t.all();
    assert!(
        all.contains("he joins your bench: that day's lineup has no spot for him"),
        "{all}"
    );
    assert!(!all.contains("--bench"), "{all}");
    // The flag is an add's alone.
    t.run("clear").run("drop maxey --bench");
    assert!(t
        .all()
        .contains("drop: no flag --bench: the flags are -y, --yes and --dry"));
    t.run("add coby --now");
    assert!(t
        .all()
        .contains("add: no flag --now: the flags are --bench, --claim, -y, --yes and --dry"));
    assert_eq!(t.host.calls_of("plan").len(), 3);
}

#[test]
fn an_add_says_what_a_waiver_claim_costs_and_claims_only_with_its_flag() {
    let mut t = term();
    t.host.answer("plan", |args| {
        let who =
            |name: &str, id: i64| json!({ "who": { "name": name, "nbaId": null, "espnId": id } });
        let drop = &args["op"]["drop"];
        Ok(json!({ "plan": { "id": 9, "kind": "add", "team": "Paint Beasts", "day": "Thu 12/24", "scheduled": true,
            "add": who("Coby White", 4395651), "games": 2, "gain": 12.5,
            "drop": if drop.is_null() { json!(null) } else { who("Tyrese Maxey", 4431678) },
            "claim": { "until": "Thu 12/24", "on": args["op"]["claim"] } } }))
    });
    let waits = "he's on waivers until Thu 12/24: a team that claims him gets him first";
    let costs = "win him and your team goes to the back of the waiver order";
    t.run("add coby --dry");
    let all = t.all();
    assert!(
        all.contains(waits)
            && all.contains("add --claim … claims him for Thu 12/24")
            && !all.contains(costs),
        "{all}"
    );
    t.run("clear").run("add coby --claim --dry");
    let all = t.all();
    assert!(
        all.contains(costs) && !all.contains(waits) && !all.contains("… claims him"),
        "{all}"
    );
    assert!(!all.contains("goes only if you win him"), "{all}");
    t.run("clear").run("add coby drop maxey --claim --dry");
    let all = t.all();
    assert!(
        all.contains("Tyrese Maxey goes only if you win him") && all.contains(costs),
        "{all}"
    );
    t.run("drop maxey --claim");
    assert!(t
        .all()
        .contains("drop: no flag --claim: the flags are -y, --yes and --dry"));
}

#[test]
fn the_gray_guess_is_the_right_arrows_and_tab_completes() {
    let mut t = term();
    t.run("stats Victor Wembanyama");
    // What is typed starts a line from the history: the rest shows in gray after the caret.
    t.keys("st");
    let row = "/paint-beasts ❯ stats Victor Wembanyama";
    assert_eq!(t.cursor_row().1, row);
    let typed = "/paint-beasts ❯ st".chars().count() as u16;
    assert_eq!(t.cursor_col(), typed);
    // Tab completes the command instead (stats and start), and the guess hides while it lists.
    t.keys("\t");
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯ stats");
    // Esc puts back what was typed, and the guess with it; → takes it, the caret at its end.
    t.keys("\x1b");
    assert_eq!(t.cursor_row().1, row);
    t.keys("\x1b[C");
    assert_eq!(
        (t.cursor_row().1.as_str(), t.cursor_col()),
        (row, row.chars().count() as u16)
    );
    t.keys("\r");
    assert_eq!(
        t.all().matches("❯ stats Victor Wembanyama").count(),
        2,
        "it ran again"
    );
    // ⌃E takes it too.
    t.keys("st").keys("\x05");
    assert_eq!(t.cursor_row().1, row);
}

#[test]
fn the_gray_guess_leads_somewhere_from_here() {
    let mut t = term();
    t.run("cd /scout").run("cd ~");
    assert_eq!(t.cursor_row().1, "/ ❯");
    // `cd /scout` leads to a page of the app: the guess is a team (the folder Tab offers first).
    t.keys("cd ");
    assert_eq!(t.cursor_row().1, "/ ❯ cd paint-beasts/");
    t.keys("\x1b[C").keys("\r");
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯");
    // In a team, the guess is today's day.
    t.keys("cd ");
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯ cd tue/");
    // Back at the top, the history's guess is the team gone into, not `cd ..`: there is no up.
    t.keys("\x15").run("cd ..").keys("c");
    assert_eq!(t.cursor_row().1, "/ ❯ cd paint-beasts/");
    t.keys("d .");
    assert_eq!(t.cursor_row().1, "/ ❯ cd .");
    // Under a team there is one, once it is typed.
    t.keys("\x15").run("cd paint-beasts/week").keys("cd ");
    assert_eq!(t.cursor_row().1, "/paint-beasts/week ❯ cd tue/");
    t.keys(".");
    assert_eq!(t.cursor_row().1, "/paint-beasts/week ❯ cd ..");
}

#[test]
fn the_gray_guess_checks_the_word_the_command_runs() {
    let mut t = term();
    t.run("cd ..")
        .run("cd @missing")
        .run("cd --bad /paint-beasts");
    assert_eq!(t.cursor_row().1, "/ ❯");
    // `cd` runs its first word: `@missing` and `--bad` are folders that aren't there, so neither line
    // is a guess (only `ls` lists a macro, only `cd` goes back with `-`). The guess is a team.
    t.keys("cd ");
    assert_eq!(t.cursor_row().1, "/ ❯ cd paint-beasts/");
}

#[test]
fn the_folder_guess_is_never_where_the_prompt_is() {
    let mut t = term();
    t.run("cd tue");
    assert_eq!(t.cursor_row().1, "/paint-beasts/week/tue ❯");
    // Today's day is where the prompt is: no guess, and → leaves the line as typed.
    t.keys("cd ../");
    assert_eq!(t.cursor_row().1, "/paint-beasts/week/tue ❯ cd ../");
    t.keys("\x1b[C");
    assert_eq!(t.cursor_row().1, "/paint-beasts/week/tue ❯ cd ../");
    // Tab lists the days.
    t.keys("\t");
    let s = t.screen();
    let at = s.iter().position(|r| r.ends_with("❯ cd ../mon/")).unwrap();
    assert!(
        s[at + 1].contains("mon/") && s[at + 2].contains("tue/"),
        "{s:?}"
    );
}

#[test]
fn tab_completes_and_lists() {
    let mut t = term();
    t.keys("cd t").keys("\t");
    assert_eq!(
        t.cursor_row().1,
        "/paint-beasts ❯ cd tue/",
        "the week's days are folders"
    );
    t.keys("\x15").keys("s").keys("\t");
    // stats, swap, start: a picker under the prompt, the first lit and on the line.
    let s = t.screen();
    let at = s.iter().position(|r| r.ends_with("❯ stats")).unwrap();
    assert!(
        s[at + 1].contains("stats") && s[at + 2].contains("swap") && s[at + 3].contains("start"),
        "{s:?}"
    );
    assert!(s[at + 4].contains("1 of 3"), "{s:?}");
    // ⇥ and ↓ go down, ⇧⇥ and ↑ go up, and each puts its choice on the line.
    t.keys("\t");
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯ swap");
    t.keys("\x1b[B");
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯ start");
    t.keys("\x1b[A").keys("\x1b[Z");
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯ stats");
    t.keys("\x1b");
    assert_eq!(
        t.cursor_row().1,
        "/paint-beasts ❯ s",
        "Esc puts back what was typed"
    );
    t.keys("tats vic").keys("\t");
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯ stats Victor Wembanyama");
}

/// The player directory, as the API searches it: the letters anywhere in the name.
fn directory(t: &Term) {
    t.host.answer("search", |a| {
        let q = a["q"].as_str().unwrap().to_lowercase();
        let all = [
            ("Bronny James", "LAL", 1642355),
            ("LeBron James", "LAL", 2544),
            ("Victor Wembanyama", "SAS", 1641705),
        ];
        let hits = all.iter().filter(|p| p.0.to_lowercase().contains(&q));
        let hits = hits.map(
            |(name, team, id)| json!({ "id": id, "name": name, "team": team, "position": "F" }),
        );
        Ok(json!({ "players": hits.collect::<Vec<Value>>() }))
    });
}

#[test]
fn tab_finds_any_player_outside_a_team() {
    let mut t = term();
    directory(&t);
    t.run("cd /scout").keys("stats wemban").keys("\t");
    assert_eq!(t.cursor_row().1, "/scout ❯ stats Victor Wembanyama");
    assert_eq!(
        t.host.calls_of("search"),
        vec![json!({ "q": "wemban", "limit": 50 })]
    );
    // Several open the picker. No one's team is known here, so none is called a free agent.
    t.keys("\x15").keys("open bron").keys("\t");
    assert_eq!(t.cursor_row().1, "/scout ❯ open Bronny James");
    let s = t.screen();
    assert!(s.iter().any(|r| r.contains("LeBron James")), "{s:?}");
    assert!(s.iter().any(|r| r.contains("1 of 2")), "{s:?}");
    assert!(!s.iter().any(|r| r.contains("free agent")), "{s:?}");
    t.keys("\t").keys("\r");
    assert_eq!(t.cursor_row().1, "/scout ❯ open LeBron James");
    // What everyone calls him is looked up by his name.
    t.keys("\x15").keys("view player wemby").keys("\t");
    assert_eq!(t.cursor_row().1, "/scout ❯ view player Victor Wembanyama");
    // Once he is found, what comes after his name is offered.
    t.keys("\x15").keys("plays wemban").keys("\t");
    assert_eq!(t.cursor_row().1, "/scout ❯ plays Victor Wembanyama");
    let asked = t.host.calls_of("search").len();
    t.host.hold("search");
    t.keys(" thr").keys("\t");
    assert_eq!(t.cursor_row().1, "/scout ❯ plays Victor Wembanyama threes");
    assert_eq!(
        t.host.calls_of("search").len(),
        asked,
        "he is found already: nothing to wait for"
    );
}

#[test]
fn tab_looks_past_the_week_only_for_a_name_it_lacks() {
    let mut t = term();
    directory(&t);
    // On the week: no search. One letter, a macro, a write or no name at all: none either.
    for line in [
        "stats vic",
        "stats z",
        "stats @zz",
        "stats ",
        "bench bron",
        "add bron",
        "drop bron",
        "bron",
        "cd bron",
        "plays -n",
        "view 12/25",
    ] {
        t.keys("\x15").keys(line).keys("\t").keys("\x1b");
    }
    assert_eq!(t.host.calls_of("search"), Vec::<Value>::new());
    t.keys("\x15").keys("stats lebr").keys("\t");
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯ stats LeBron James");
}

#[test]
fn tab_finds_both_players_of_a_diff() {
    let mut t = term();
    directory(&t);
    t.run("cd /scout");
    for (typed, whole) in [
        ("diff wemban", "diff Victor Wembanyama"),
        // On with the second, a comma put between them.
        (" lebr", "diff Victor Wembanyama, LeBron James"),
        ("\x15diff wemby, lebr", "diff wemby, LeBron James"),
    ] {
        t.keys(typed).keys("\t");
        assert_eq!(t.cursor_row().1, format!("/scout ❯ {whole}"));
    }
    // The first on the week, the second not.
    t.keys("\x15").run("cd /paint-beasts");
    t.keys("diff Victor Wembanyama lebr").keys("\t");
    assert_eq!(
        t.cursor_row().1,
        "/paint-beasts ❯ diff Victor Wembanyama, LeBron James"
    );
}

#[test]
fn a_name_looked_up_lands_only_on_the_line_it_was_for() {
    let lebron =
        || Ok(json!({ "players": [{ "id": 2544, "name": "LeBron James", "team": "LAL" }] }));
    let mut t = term();
    t.run("cd /scout");
    // Tab again while it looks asks nothing more.
    t.host.hold("search");
    t.keys("stats lebr").keys("\t").keys("\t");
    assert_eq!(t.host.calls_of("search").len(), 1);
    assert_eq!(t.cursor_row().1, "/scout ❯ stats lebr");
    t.host.release("search", lebron());
    t.flush();
    assert_eq!(t.cursor_row().1, "/scout ❯ stats LeBron James");
    // Typed on meanwhile: the line stays as it was typed.
    t.host.hold("search");
    t.keys("\x15").keys("stats jam").keys("\t").keys("es");
    t.host.release("search", lebron());
    t.flush();
    assert_eq!(t.cursor_row().1, "/scout ❯ stats james");
    // The caret moved off the name: nothing is put where it stands now, and the next Tab there
    // has the answer.
    t.host.hold("search");
    t.keys("\x15").keys("stats lebro").keys("\t").keys("\x1b[H");
    t.host.release("search", lebron());
    t.flush();
    assert_eq!(t.cursor_row().1, "/scout ❯ stats lebro");
    assert!(!t.screen().iter().any(|r| r.contains(" of ")));
    t.keys("\x1b[F").keys("\t");
    assert_eq!(t.cursor_row().1, "/scout ❯ stats LeBron James");
    // An answer for a name typed before leaves the one asked for since to its own.
    t.host.hold("search");
    t.keys("\x15").keys("stats lebron").keys("\t");
    let first = t.host.take_held("search");
    t.keys("\x15").keys("stats bron").keys("\t");
    t.host.settle_held(&first, lebron());
    t.flush();
    assert_eq!(t.cursor_row().1, "/scout ❯ stats bron");
    t.host.release(
        "search",
        Ok(json!({ "players": [{ "id": 1642355, "name": "Bronny James" }, { "id": 2544, "name": "LeBron James" }] })),
    );
    t.flush();
    assert_eq!(t.cursor_row().1, "/scout ❯ stats Bronny James");
    assert!(t.screen().iter().any(|r| r.contains("1 of 2")));
    t.keys("\x1b");
    // A search that failed is asked again by the next Tab.
    t.host.answer("search", |_| {
        Err(Failure {
            message: "down".into(),
            ..Failure::default()
        })
    });
    t.keys("\x15").keys("stats lebron j").keys("\t");
    assert_eq!(t.cursor_row().1, "/scout ❯ stats lebron j");
    t.host.answer("search", move |_| lebron());
    t.keys("\t");
    assert_eq!(t.cursor_row().1, "/scout ❯ stats LeBron James");
}

#[test]
fn tab_builds_a_write_up_from_letters() {
    let mut t = term();
    t.host.answer("market", |_| {
        let mut w = week();
        w["marketReady"] = json!(true);
        let ps = w["players"].as_array_mut().unwrap();
        ps.push(player("Bronny James", 1642355, 5105031, "fa"));
        ps.push(player("LeBron James", 2544, 1966, "fa"));
        Ok(w)
    });
    // `bron` is in two free agents' names: a picker, the closer fit lit and on the line.
    t.keys("add bron").keys("\t");
    let s = t.screen();
    let at = s
        .iter()
        .position(|r| r.ends_with("❯ add Bronny James"))
        .unwrap_or_else(|| panic!("{s:?}"));
    assert!(
        s[at + 1].contains("Bronny James") && s[at + 1].contains("C · SAS · free agent"),
        "{s:?}"
    );
    assert!(s[at + 2].contains("LeBron James"), "{s:?}");
    assert!(s[at + 3].contains("1 of 2"), "{s:?}");
    // Tab goes to the next; Enter takes it, and runs nothing.
    t.keys("\t").keys("\r");
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯ add LeBron James");
    assert_eq!(t.all().matches("❯ add").count(), 1, "{}", t.all());
    // Tab after a name puts what can come next: `drop` (the one choice), then one of yours.
    t.keys("\t");
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯ add LeBron James drop");
    t.keys("\t");
    assert_eq!(
        t.cursor_row().1,
        "/paint-beasts ❯ add LeBron James drop Victor Wembanyama"
    );
    t.keys("\x1b[B").keys("\r");
    let whole = "/paint-beasts ❯ add LeBron James drop Tyrese Maxey";
    assert_eq!(t.cursor_row().1, whole);
    // The write is whole: Tab adds nothing, and never `-y` (the y/N stays).
    t.keys("\t");
    assert_eq!(t.cursor_row().1, whole);
    assert!(
        !t.screen().iter().any(|r| r.contains(" of ")),
        "{:?}",
        t.screen()
    );
    // The flags come with a `-`, the one that sends nothing first.
    t.keys("-").keys("\t");
    assert_eq!(t.cursor_row().1, format!("{whole} --dry"));
    // Typing lets the picker go and goes on from the choice lit.
    t.keys("x");
    assert_eq!(t.cursor_row().1, format!("{whole} --dry x"));
    assert!(
        !t.screen().iter().any(|r| r.contains(" of 3 ·")),
        "{:?}",
        t.screen()
    );
    assert_eq!(
        t.all().matches("❯ add").count(),
        1,
        "nothing ran: {}",
        t.all()
    );
}

#[test]
fn one_match_goes_straight_on_the_line() {
    let mut t = term();
    t.keys("swap wemb").keys("\t");
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯ swap Victor Wembanyama");
    // The one other player of yours is all a swap can take next.
    t.keys("\t");
    assert_eq!(
        t.cursor_row().1,
        "/paint-beasts ❯ swap Victor Wembanyama Tyrese Maxey"
    );
}

/// The test terminal with 20 free agents on the market.
fn twenty_free_agents() -> Term {
    let t = term();
    t.host.answer("market", |_| {
        let mut w = week();
        w["marketReady"] = json!(true);
        let ps = w["players"].as_array_mut().unwrap();
        for i in 0..20 {
            ps.push(player(
                &format!("Free Agent {i:02}"),
                9000 + i,
                8000 + i,
                "fa",
            ));
        }
        Ok(w)
    });
    t
}

#[test]
fn a_waiting_tab_keeps_its_way() {
    let mut t = twenty_free_agents();
    // The free agents aren't read yet: ⇧⇥ waits for them, then lights the last, as it would have.
    t.keys("add ").keys("\x1b[Z");
    assert_eq!(t.host.calls_of("market").len(), 1);
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯ add Free Agent 19");
    assert!(
        t.screen().iter().any(|r| r.contains("20 of 20")),
        "{:?}",
        t.screen()
    );
}

#[test]
fn the_picker_fits_and_follows_a_resize() {
    let mut t = twenty_free_agents();
    t.keys("add ").keys("\t");
    for _ in 0..11 {
        t.keys("\x1b[B");
    }
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯ add Free Agent 11");
    // Twelve rows show six choices: the lit one is among them.
    resize_to(&mut t, 80, 12);
    let s = t.screen();
    assert!(s.iter().any(|r| r.contains("12 of 20")), "{s:?}");
    assert!(
        s.iter()
            .any(|r| r.trim_start().starts_with("Free Agent 11")),
        "{s:?}"
    );
    // Four rows: the prompt, two choices and the picker's last line, the prompt still on screen.
    resize_to(&mut t, 80, 4);
    let s = t.screen();
    assert_eq!(s.len(), 4, "{s:?}");
    assert!(s[0].ends_with("❯ add Free Agent 11"), "{s:?}");
    assert!(s[3].contains("12 of 20"), "{s:?}");
}

#[test]
fn the_picker_scrolls_to_the_choice_lit() {
    let mut t = twenty_free_agents();
    t.keys("add ").keys("\t");
    assert!(
        t.screen().iter().any(|r| r.contains("1 of 20")),
        "{:?}",
        t.screen()
    );
    // ⇧⇥ from the first goes round to the last, and the window follows it.
    t.keys("\x1b[Z");
    let s = t.screen();
    assert!(s.iter().any(|r| r.contains("20 of 20")), "{s:?}");
    assert!(
        s.iter()
            .any(|r| r.trim_start().starts_with("Free Agent 19")),
        "{s:?}"
    );
    assert!(
        !s.iter()
            .any(|r| r.trim_start().starts_with("Free Agent 00")),
        "{s:?}"
    );
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯ add Free Agent 19");
}

#[test]
fn a_late_tab_answer_stays_where_it_was_asked() {
    let mut t = term();
    t.host.hold("macro");
    t.keys("drop @worst").keys("\t");
    assert_eq!(t.host.calls_of("macro").len(), 1);
    // Before the answer comes, the line is cleared and the prompt moves to Tuesday.
    t.keys("\x15").run("cd tue");
    let worst = |p: Value| json!({ "picks": [{ "player": p, "note": "lowest value" }] });
    t.host.release(
        "macro",
        Ok(worst(player("Tyrese Maxey", 1630178, 4431678, "roster"))),
    );
    t.flush();
    // Tuesday's picks are asked for, not taken from the week's late answer.
    t.host.answer("macro", move |_| {
        Ok(worst(player(
            "Victor Wembanyama",
            1641705,
            5104157,
            "roster",
        )))
    });
    t.keys("drop @worst").keys("\t");
    let calls = t.host.calls_of("macro");
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert_eq!(calls[1]["day"], json!(1));
    assert_eq!(
        t.cursor_row().1,
        "/paint-beasts/week/tue ❯ drop Victor Wembanyama"
    );
}

#[test]
fn a_writes_macro_is_asked_of_the_writes_own_team() {
    let mut t = Term::new();
    t.host.hold("week");
    t.shell.set_world(world());
    t.flush();
    let worst = json!({ "picks": [{ "player": player("Tyrese Maxey", 1630178, 4431678, "roster"), "note": "lowest value" }] });
    t.host.answer("macro", move |_| Ok(worst.clone()));
    t.host
        .answer("plan", |_| Err(Failure::new("the plan stops here")));
    t.run("drop @worst");
    // While the write reads its week, its team goes and another takes the name: the prompt goes
    // back to /week, and the write's macro is still asked of the team it started in.
    let w: super::data::WorldIn = serde_json::from_value(json!({
        "teams": [{ "id": 8, "name": "Paint Beasts" }, { "id": 9, "name": "Minomjep" }],
        "signedIn": true,
        "user": "u1",
    }))
    .unwrap();
    t.shell.set_world(w);
    t.flush();
    t.host.release("week", Ok(week()));
    t.flush();
    let macros = t.host.calls_of("macro");
    assert_eq!(macros.len(), 1, "{}", t.all());
    assert_eq!(macros[0]["teamId"], json!(7));
    assert_eq!(t.host.calls_of("plan")[0]["teamId"], json!(7));
}

#[test]
fn stats_prints_a_table_and_a_sparkline() {
    let mut t = term();
    t.host.answer("stats", |args| {
        assert_eq!(args, &json!({ "nbaId": 1641705 }));
        let logs: Vec<Value> = (1..=12).map(|d| json!({ "date": format!("2026-12-{d:02}"), "opponent": "LAL", "home": d % 2 == 0, "fpts": 30 + d, "pts": 20, "reb": 10, "ast": 3, "min": 34, "fgm": 8, "fga": 15, "ftm": 4, "fta": 5, "fg3m": 1 })).collect();
        Ok(json!({ "id": 1641705, "name": "Victor Wembanyama", "team": "SAS", "games_played": 12,
            "avg_stats": { "avg_fpts": 36.5, "avg_points": 20.0, "avg_rebounds": 10.0, "avg_assists": 3.0, "avg_minutes": 33.6, "avg_fgm": 8.0, "avg_fga": 15.0, "avg_ftm": 4.0, "avg_fta": 5.0, "avg_fg3m": 1.0 },
            "game_logs": logs }))
    });
    t.run("stats wemban");
    let all = t.all();
    assert!(
        all.contains("Victor Wembanyama  SAS · C · 12 games"),
        "{all}"
    );
    assert!(all.contains("season        34  20.0  10.0  3.0"), "{all}");
    assert!(all.contains("12/12 v LAL   34    20"), "{all}");
    assert!(all.contains("12/9 @LAL"), "{all}");
    assert!(all.contains("FPTS by game · 12 games · 31 to 42"), "{all}");
    assert!(all.contains('█'), "the sparkline's tallest bar: {all}");
    // The name is a link to his Scout sheet (OSC 8), with his ESPN id for the stats pane.
    let out = t.host.out.borrow().clone();
    let at = out
        .find("scout?p=1641705")
        .map(|i| &out[i.saturating_sub(40)..(i + 80).min(out.len())]);
    assert!(
        out.contains("\x1b]8;;https://cv.test/scout?p=1641705&espn=5104157\x1b\\"),
        "{at:?}"
    );
}

#[test]
fn a_failed_stats_read_says_so() {
    let mut t = term();
    t.host
        .answer("stats", |_| Err(Failure::new("the API is down")));
    t.run("stats wembanyama");
    let all = t.all();
    assert!(all.contains("the API is down"), "{all}");
    assert!(!all.contains("no stats stored"), "{all}");
}

#[test]
fn view_takes_the_screen_until_q() {
    let mut t = term();
    t.host.answer("stats", |_| {
        Ok(json!({ "id": 1641705, "name": "Victor Wembanyama", "team": "SAS", "games_played": 0 }))
    });
    t.run("view wembanyama");
    assert!(t.vt.screen().alternate_screen());
    assert_eq!(
        t.host.calls_of("mode"),
        vec![json!({ "view": "Victor Wembanyama" })]
    );
    t.keys("q");
    assert!(!t.vt.screen().alternate_screen());
    assert!(t
        .all()
        .contains("Victor Wembanyama · his season, drawn with ratatui"));
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯");
}

#[test]
fn ctrl_c_stops_a_read() {
    let mut t = term();
    t.host.hold("search");
    t.run("stats nobody here");
    assert!(
        t.screen().iter().any(|r| r == "  looking for nobody here…"),
        "{:?}",
        t.screen()
    );
    assert_eq!(
        t.cursor_row().1,
        "  looking for nobody here…",
        "the prompt waits for the command"
    );
    t.keys("\x03");
    let s = t.screen();
    assert!(!s.iter().any(|r| r.contains("looking for")), "{s:?}");
    assert_eq!(s[s.len() - 2], "^C");
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯");
}

#[test]
fn dime_streams_its_answer() {
    let mut t = term();
    t.host.answer("dime_new", |args| {
        assert_eq!(args["teamId"], json!(7));
        Ok(json!({ "id": 44 }))
    });
    t.host.hold("dime_turn");
    t.run("cd tue").run("dime \"is wemby playing\"");
    let turn = t.host.calls_of("dime_turn")[0].clone();
    assert_eq!(turn["place"], json!("the terminal pane at /paint-beasts/week/tue (Paint Beasts, week 10, Tue 12/22); the page behind it is Week · Paint Beasts"));
    let stream = turn["stream"].as_u64().unwrap() as u32;
    for e in [
        json!({ "event": "_sent" }),
        json!({ "event": "_open" }),
        json!({ "event": "status", "data": { "text": "Reading your matchup", "kind": "tool", "tool": "get_matchup" } }),
        json!({ "event": "text", "data": { "delta": "Yes: **Wemby** plays tonight. Run `stats wemby` for his line." } }),
    ] {
        t.shell.event(stream, e);
    }
    t.flush();
    let s = t.screen().join("\n");
    assert!(
        s.contains("● Dime reads /paint-beasts/week/tue · Paint Beasts · week 10"),
        "{s}"
    );
    assert!(s.contains("⎿ get_matchup Reading your matchup"), "{s}");
    assert!(
        s.contains("Yes: Wemby plays tonight. Run stats wemby for his line. ▌"),
        "{s}"
    );
    assert!(s.contains("⌃C stops reading"), "{s}");
    t.shell.event(stream, json!({ "event": "done", "data": { "outcome": "ok", "cost_usd": 0.0123, "duration_ms": 4200 } }));
    t.host.release("dime_turn", Ok(Value::Null));
    t.flush();
    let all = t.all();
    assert!(
        all.contains("dime -c follows up · saved on the AI desk · $0.012 · 4.2 s"),
        "{all}"
    );
    assert_eq!(t.cursor_row().1, "/paint-beasts/week/tue ❯");
    // -c follows the chat from here.
    assert_eq!(
        t.host.calls_of("persist").last().unwrap()["dimeLast"],
        json!({ "u1:7": 44 })
    );
    t.host.answer("dime_turn", |args| {
        assert_eq!(args["conversationId"], json!(44));
        Ok(Value::Null)
    });
    t.run("dime -c and tomorrow?");
    assert_eq!(t.host.calls_of("dime_new").len(), 1);
}

#[test]
fn a_cut_stream_is_a_turn_taken() {
    // The stream drops after the server took the turn, before its events came: -c still follows
    // the chat, and ⌃C pressed first doesn't make it "nothing was sent".
    let mut t = term();
    t.host.answer("dime_new", |_| Ok(json!({ "id": 44 })));
    t.host.hold("dime_turn");
    t.run("dime what now");
    t.keys("\x03");
    t.host.release(
        "dime_turn",
        Err(Failure {
            cut: true,
            ..Default::default()
        }),
    );
    t.flush();
    let all = t.all();
    assert!(!all.contains("nothing was sent"), "{all}");
    assert!(
        all.contains("^C · stopped reading: Dime still finishes"),
        "{all}"
    );
    assert_eq!(
        t.host.calls_of("persist").last().unwrap()["dimeLast"],
        json!({ "u1:7": 44 })
    );
}

#[test]
fn a_question_let_go_of_is_followed_once_taken() {
    // ⌃C before the server's answer began, and the host lets go at once; the server took the
    // question all the same, and says so later.
    let mut t = term();
    let ids = std::cell::Cell::new(43);
    t.host.answer("dime_new", move |_| {
        ids.set(ids.get() + 1);
        Ok(json!({ "id": ids.get() }))
    });
    let let_go = |t: &mut Term| {
        t.host.hold("dime_turn");
        t.run("dime what now");
        let turns = t.host.calls_of("dime_turn");
        let stream = turns.last().unwrap()["stream"].as_u64().unwrap() as u32;
        t.shell.event(stream, json!({ "event": "_sent" }));
        t.keys("\x03");
        t.host.release("dime_turn", Ok(Value::Null));
        t.flush();
        stream
    };
    let followed = |t: &Term| t.host.calls_of("persist").last().unwrap()["dimeLast"].clone();
    let first = let_go(&mut t);
    assert_eq!(followed(&t), json!({}));
    t.shell.event(first, json!({ "event": "_open" }));
    t.flush();
    assert_eq!(followed(&t), json!({ "u1:7": 44 }));
    // Two let go of: the one taken first is followed, and the older one's late word changes nothing.
    let second = let_go(&mut t);
    let third = let_go(&mut t);
    t.shell.event(third, json!({ "event": "_open" }));
    t.shell.event(second, json!({ "event": "_open" }));
    t.flush();
    assert_eq!(followed(&t), json!({ "u1:7": 46 }));
}

#[test]
fn a_folder_stays_with_its_team() {
    let mut t = term();
    t.run("cd tue");
    assert_eq!(t.cursor_row().1, "/paint-beasts/week/tue ❯");
    // Renamed: the prompt follows the team to its new folder.
    let mut w = world();
    w.teams.as_mut().unwrap()[0].name = "Paint Beasts Two".into();
    t.shell.set_world(w);
    t.flush();
    assert_eq!(t.cursor_row().1, "/paint-beasts-two/week/tue ❯");
    // Gone, and another team took its old name: the folder's name now means that team, so the
    // prompt goes back to /week instead of moving into it.
    let w: WorldIn = serde_json::from_value(json!({
        "teams": [{ "id": 8, "name": "Paint Beasts Two" }, { "id": 9, "name": "Minomjep" }],
        "signedIn": true,
        "user": "u1",
    }))
    .unwrap();
    t.shell.set_world(w);
    t.flush();
    assert_eq!(t.cursor_row().1, "/ ❯");
}

#[test]
fn ctrl_c_stops_reading_dime() {
    let mut t = term();
    t.host.answer("dime_new", |_| Ok(json!({ "id": 44 })));
    t.host.hold("dime_turn");
    t.run("dime what now");
    let stream = t.host.calls_of("dime_turn")[0]["stream"].as_u64().unwrap() as u32;
    t.shell.event(stream, json!({ "event": "_sent" }));
    t.shell.event(stream, json!({ "event": "_open" }));
    t.flush();
    t.keys("\x03");
    assert_eq!(
        t.host.calls_of("dime_stop"),
        vec![json!({ "stream": stream })]
    );
    t.host.release(
        "dime_turn",
        Err(Failure {
            code: "STOPPED".into(),
            ..Default::default()
        }),
    );
    t.flush();
    assert!(
        t.all().contains(
            "^C · stopped reading: Dime still finishes this answer and saves it on the AI\n  desk"
        ),
        "{}",
        t.all()
    );
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯");
}

#[test]
fn the_demo_answers_without_asking() {
    let mut t = term();
    let mut w = world();
    w.demo = true;
    w.signed_in = false;
    t.shell.set_world(w);
    t.flush();
    t.run("dime what is the page telling me");
    let all = t.all();
    assert!(
        all.contains("This is the demo, so this answer is a sample and nothing was sent."),
        "{all}"
    );
    assert!(
        all.contains("The roster it would read (a sample table)"),
        "{all}"
    );
    assert!(
        all.contains("demo: a sample of how Dime answers here"),
        "{all}"
    );
    assert!(t.host.calls_of("dime_new").is_empty());
}

#[test]
fn a_long_answer_scrolls_into_the_scrollback() {
    let mut t = term();
    t.host.answer("dime_new", |_| Ok(json!({ "id": 1 })));
    t.host.hold("dime_turn");
    t.run("dime tell me everything");
    let stream = t.host.calls_of("dime_turn")[0]["stream"].as_u64().unwrap() as u32;
    for i in 1..=40 {
        t.shell.event(stream, json!({ "event": "text", "data": { "delta": format!("Paragraph {i} of the answer.\n\n") } }));
        t.flush();
    }
    t.shell.event(
        stream,
        json!({ "event": "done", "data": { "outcome": "ok" } }),
    );
    t.host.release("dime_turn", Ok(Value::Null));
    t.flush();
    let all = t.all();
    for i in 1..=40 {
        assert_eq!(
            all.matches(&format!("Paragraph {i} of the answer."))
                .count(),
            1,
            "paragraph {i} once: {all}"
        );
    }
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯");
}

fn resize_to(t: &mut super::testing::Term, cols: u16, rows: u16) {
    let codes = t.shell.before_resize();
    t.vt.process(codes.as_bytes());
    t.vt.screen_mut().set_size(
        std::num::NonZeroU16::new(rows).unwrap(),
        std::num::NonZeroU16::new(cols).unwrap(),
    );
    t.shell.resize(cols, rows);
    t.flush();
}

/// What a terminal shows of `codes`: the text, without escape sequences or control characters.
fn visible(codes: &str) -> String {
    let mut out = String::new();
    let mut it = codes.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\x1b' {
            if !c.is_control() {
                out.push(c);
            }
            continue;
        }
        match it.next() {
            // CSI: parameters, then one final letter.
            Some('[') => {
                for c in it.by_ref() {
                    if c.is_ascii_alphabetic() || c == '~' {
                        break;
                    }
                }
            }
            // OSC: up to ESC \.
            Some(']') => {
                while let Some(c) = it.next() {
                    if c == '\x1b' && it.peek() == Some(&'\\') {
                        it.next();
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// A Dime answer streamed to a fresh terminal `cols` by `rows`, in pieces of `chunk` characters
/// (0: all at once); what the terminal holds after, scrollback and screen.
fn streamed(answer: &str, chunk: usize, cols: u16, rows: u16) -> String {
    let mut t = term();
    resize_to(&mut t, cols, rows);
    t.host.answer("dime_new", |_| Ok(json!({ "id": 1 })));
    t.host.hold("dime_turn");
    t.run("dime tell me everything");
    let stream = t.host.calls_of("dime_turn")[0]["stream"].as_u64().unwrap() as u32;
    let chars: Vec<char> = answer.chars().collect();
    let pieces: Vec<String> = if chunk == 0 {
        vec![answer.to_string()]
    } else {
        chars.chunks(chunk).map(|c| c.iter().collect()).collect()
    };
    for p in pieces {
        t.shell
            .event(stream, json!({ "event": "text", "data": { "delta": p } }));
        t.flush();
    }
    t.shell.event(
        stream,
        json!({ "event": "done", "data": { "outcome": "ok" } }),
    );
    t.host.release("dime_turn", Ok(Value::Null));
    t.flush();
    t.all()
}

#[test]
fn a_long_answer_keeps_every_sentence_across_a_resize() {
    let mut t = term();
    // The model terminal stays 80 wide, so rows printed wider than the shell is now stay whole in
    // its scrollback (as in the pane, which keeps a row's cells when it narrows).
    let width = |t: &mut super::testing::Term, cols: u16| {
        let codes = t.shell.before_resize();
        t.vt.process(codes.as_bytes());
        t.shell.resize(cols, 24);
        t.flush();
    };
    width(&mut t, 50);
    t.host.answer("dime_new", |_| Ok(json!({ "id": 1 })));
    t.host.hold("dime_turn");
    t.run("dime tell me everything");
    let stream = t.host.calls_of("dime_turn")[0]["stream"].as_u64().unwrap() as u32;
    // One paragraph far taller than the screen: the resizes land inside it, with its top printed.
    let say = |t: &mut super::testing::Term, i: usize| {
        t.shell.event(
            stream,
            json!({ "event": "text", "data": { "delta": format!("s{i}x runs on a while. ") } }),
        );
        t.flush();
    };
    for i in 1..=60 {
        say(&mut t, i);
    }
    width(&mut t, 80);
    for i in 61..=120 {
        say(&mut t, i);
    }
    width(&mut t, 40);
    for i in 121..=180 {
        say(&mut t, i);
    }
    t.shell.event(
        stream,
        json!({ "event": "done", "data": { "outcome": "ok" } }),
    );
    t.host.release("dime_turn", Ok(Value::Null));
    t.flush();
    let all = t.all();
    // Printed once each: not dropped where the width changed, not printed again.
    for i in 1..=180 {
        let mark = format!("s{i}x");
        let n = all.matches(&mark).count();
        assert_eq!(n, 1, "{mark} {n} times: {all}");
    }
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯");
}

#[test]
fn an_answer_read_in_pieces_prints_as_it_does_whole() {
    // Marks split between events, a bold stretch taller than the screen, a stray star and tick.
    let long_bold = "the long bold stretch keeps going ".repeat(12);
    let code = "a_long_code_span with spaces inside ".repeat(12);
    let answer = format!(
        "Wemby had a **monster night**, and the `fpts` column says so.\n\n\
         **{long_bold}** and then plain words follow it for a while.\n\n\
         A stray star: rated 5* by most, and a lone tick in it`s place, then more words to wrap.\n\n\
         Code: `{code}` ends here, and **bold at the very end**"
    );
    let whole = streamed(&answer, 0, 40, 8);
    for word in ["monster", "while.", "stray", "ends", "bold at"] {
        assert_eq!(whole.matches(word).count(), 1, "{word}: {whole}");
    }
    assert!(!whole.contains("**"), "{whole}");
    for chunk in [1, 2, 3, 7] {
        assert_eq!(
            streamed(&answer, chunk, 40, 8),
            whole,
            "in pieces of {chunk}"
        );
    }
}

#[test]
fn typing_writes_only_the_letters() {
    let mut t = term();
    let wrote = |t: &mut super::testing::Term, keys: &str| {
        let before = t.host.out.borrow().len();
        t.keys(keys);
        let out = t.host.out.borrow()[before..].to_string();
        out
    };
    // A screen reader hears what is written: the letters, not the prompt again.
    assert_eq!(visible(&wrote(&mut t, "l")), "l");
    assert_eq!(visible(&wrote(&mut t, "s")), "s");
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯ ls");
    assert_eq!(visible(&wrote(&mut t, " ")), "");
    assert_eq!(visible(&wrote(&mut t, "\x7f\x7f")), "");
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯ l");
    assert_eq!(t.vt.screen().cursor_position().1, 17);
    assert_eq!(visible(&wrote(&mut t, "\x7f")), "");
    assert_eq!(t.vt.screen().cursor_position().1, 16);
    // Nothing changed, nothing written.
    t.shell.resize(80, 24);
    assert_eq!(wrote(&mut t, ""), "");
}

#[test]
fn resizes_redraw_the_prompt() {
    let mut t = term();
    t.keys("stats wemb");
    let codes = t.shell.before_resize();
    t.vt.process(codes.as_bytes());
    t.vt.screen_mut().set_size(
        std::num::NonZeroU16::new(24).unwrap(),
        std::num::NonZeroU16::new(50).unwrap(),
    );
    t.shell.resize(50, 24);
    t.flush();
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯ stats wemb");
    assert_eq!(
        t.screen().iter().filter(|r| r.contains("❯")).count(),
        1,
        "{:?}",
        t.screen()
    );
}

// ---- a team day to day: matchup, roster, fa, pickups, games, news ----

fn who(name: &str, nba: i64) -> Value {
    json!({ "name": name, "nbaId": nba, "espnId": nba + 1 })
}

fn day_tag() -> Value {
    json!({ "index": 1, "key": "tue", "label": "Tue 12/22", "kind": "today" })
}

/// The server's answers, as `fantasy::terminal::read` lays them out.
fn matchup_answer() -> Value {
    let man = |name: &str, state: &str, text: &str, points: f64, projected: bool| {
        json!({ "player": who(name, 5), "game": { "state": state, "text": text }, "points": points,
                "projected": projected, "counts": true, "health": null })
    };
    json!({
        "week": { "period": 10, "range": "Dec 21 – 27" }, "format": "points",
        "you": { "name": "Paint Beasts", "now": 412.5, "projected": 1034.5, "left": 21 },
        "opp": { "name": "Lvl. 9 Ogres", "now": 398.0, "projected": 990.25, "left": 19 },
        "record": null, "categories": [], "chance": 0.62, "age": 12,
        "day": { "index": 1, "key": "tue", "label": "Tue 12/22", "kind": "today",
            "you": { "actual": 41.5, "projected": 230.0, "live": 1, "done": 0, "toPlay": 6 },
            "opp": { "actual": null, "projected": 220.0, "live": 0, "done": 0, "toPlay": 7 },
            "asToday": { "you": false, "opp": false },
            "rows": [
                { "slot": "C", "group": "active", "edge": "you",
                  "you": man("Victor Wembanyama", "live", "LAL Q3 4:12", 41.5, false),
                  "opp": man("Derrick White", "pre", "@MIA 7:30P", 33.0, true) },
                { "slot": "BE", "group": "bench", "edge": null, "you": null,
                  "opp": { "player": who("Tyler Herro", 9), "game": null, "points": null, "projected": true,
                           "counts": false, "health": "day to day" } }
            ] }
    })
}

#[test]
fn matchup_shows_a_day_spot_against_spot() {
    let mut t = term();
    t.host.answer("terminal", |_| Ok(matchup_answer()));
    t.run("matchup");
    let all = t.all();
    for row in [
        "  Paint Beasts 412.5 v Lvl. 9 Ogres 398.0   week 10 · Dec 21 – 27",
        "  projected 1,034.5 v 990.3 · 62% to win · games left 21 v 19",
        "  you 41.5 of 230.0 · 1 on now · 6 to play",
        "  Victor Wembanyama  41.5  ◂ C     33.0  Derrick White",
        "  (open)                     BE       ·  Tyler Herro dtd",
    ] {
        assert!(all.contains(row), "{row}\n{all}");
    }
    assert!(
        !all.contains("LAL Q3"),
        "no room for the games at 80: {all}"
    );
    assert_eq!(
        t.host.calls_of("terminal"),
        vec![json!({ "teamId": 7, "what": "matchup", "query": { "day": null } })],
        "the server picks the day (today) for the team's own folder"
    );

    // The day folder's day, a day by name, and one the week doesn't have.
    t.run("cd tue")
        .run("matchup")
        .run("matchup mon")
        .run("matchup yesterday");
    let days: Vec<Value> = t.host.calls_of("terminal")[1..]
        .iter()
        .map(|c| c["query"]["day"].clone())
        .collect();
    assert_eq!(days, vec![json!(1), json!(0), json!(0)]);
    t.run("matchup fri").run("matchup tomorrow");
    let all = t.all();
    assert!(all.contains("matchup: no day fri this week"), "{all}");
    assert!(
        all.contains("matchup: tomorrow isn't in this week"),
        "{all}"
    );
    assert_eq!(t.host.calls_of("terminal").len(), 4);
}

/// The matchup while games are on, Wemby at `points` and `to_play` of yours still to come.
fn matchup_at(points: f64, live: u32, to_play: u32) -> Value {
    let mut m = matchup_answer();
    m["you"]["now"] = json!(371.0 + points);
    m["day"]["you"] =
        json!({ "actual": points, "projected": 230.0, "live": live, "done": 0, "toPlay": to_play });
    m["day"]["opp"]["toPlay"] = json!(to_play);
    m["day"]["rows"][0]["you"]["points"] = json!(points);
    m
}

/// `matchup --watch` with the stream up.
fn watching() -> (Term, u32) {
    let mut t = term();
    t.host.hold("live");
    t.host.answer("terminal", |_| Ok(matchup_at(41.5, 1, 6)));
    t.run("matchup --watch");
    let stream = t.host.calls_of("live")[0]["stream"].as_u64().unwrap() as u32;
    t.shell.event(stream, json!({ "event": "_up" }));
    t.flush();
    (t, stream)
}

fn pushed(nba: i64) -> Value {
    json!({ "event": "lines", "data": { "games": [], "lines": [{ "player_id": nba, "fpts": 44 }] } })
}

#[test]
fn a_watched_matchup_follows_the_box_scores() {
    let (mut t, stream) = watching();
    let shown = t.screen().join("\n");
    assert!(shown.contains("● live · ⌃C stops"), "{shown}");
    assert!(
        !shown.contains("Tyler Herro"),
        "the bench waits for the end: {shown}"
    );
    let reads = |t: &Term| t.host.calls_of("terminal").len();
    assert_eq!(
        reads(&t),
        2,
        "read for the command, and once the stream is up"
    );

    // Nobody of the matchup's: nothing to read. One of its players: read again, in place.
    t.shell.event(stream, pushed(999));
    t.flush();
    assert_eq!(reads(&t), 2);
    t.host.answer("terminal", |_| Ok(matchup_at(44.5, 1, 6)));
    t.shell.event(stream, pushed(5));
    t.flush();
    assert_eq!(reads(&t), 3);
    let all = t.all();
    assert!(all.contains("Paint Beasts 415.5 v"), "{all}");
    assert!(all.contains("● live · Victor Wembanyama +3.0"), "{all}");
    assert_eq!(
        all.matches("Lvl. 9 Ogres 398.0").count(),
        1,
        "redrawn: {all}"
    );

    // Pushes that come while a read is out are one read after it.
    t.host.hold("terminal");
    for _ in 0..3 {
        t.shell.event(stream, pushed(5));
        t.flush();
    }
    assert_eq!(reads(&t), 4);
    t.host.release("terminal", Ok(matchup_at(46.5, 1, 6)));
    t.flush();
    assert_eq!(reads(&t), 5);

    // A dropped stream says so, and what was missed is read when it is back.
    t.shell.event(stream, json!({ "event": "_lost" }));
    t.flush();
    assert!(t.all().contains("the live scores dropped"));
    t.shell.event(stream, json!({ "event": "_up" }));
    t.flush();
    assert_eq!(reads(&t), 6);

    // ⌃C leaves the whole of it printed, once, and tells the host.
    t.keys("\u{3}");
    let all = t.all();
    assert!(
        all.contains("Tyler Herro") && all.contains("^C · stopped"),
        "{all}"
    );
    assert_eq!(all.matches("Lvl. 9 Ogres 398.0").count(), 1, "{all}");
    assert_eq!(
        t.host.calls_of("plays_stop"),
        vec![json!({ "stream": stream })]
    );
    t.keys("ls");
    assert!(t.cursor_row().1.ends_with("❯ ls"), "{:?}", t.cursor_row());
}

#[test]
fn a_watched_matchup_ends_with_the_days_games() {
    let (mut t, stream) = watching();
    t.host.answer("terminal", |_| Ok(matchup_at(52.0, 0, 0)));
    t.shell.event(
        stream,
        json!({ "event": "final", "data": { "games": [], "lines": [] } }),
    );
    t.flush();
    let all = t.all();
    assert!(all.contains("Paint Beasts 423.0 v"), "{all}");
    assert!(all.contains("today's games are over"), "{all}");
    assert_eq!(t.host.calls_of("plays_stop").len(), 1);
    // Asked for again, there is nothing to follow.
    t.run("matchup -w");
    assert!(t.all().contains("nobody left to play today"));
    assert_eq!(t.host.calls_of("live").len(), 1);
}

#[test]
fn what_a_matchup_cannot_watch_is_said() {
    let mut t = term();
    t.host.answer("terminal", |_| Ok(matchup_at(41.5, 1, 6)));
    t.run("matchup mon --watch").run("matchup --follow");
    let all = t.all();
    assert!(
        all.contains("matchup: --watch follows today's games"),
        "{all}"
    );
    assert!(all.contains("matchup: don't know \"--follow\""), "{all}");
    assert!(t.host.calls_of("terminal").is_empty());
    // A host with no live wire: the matchup as it stands, and why it stops there.
    t.host.answer("live", |_| {
        Err(Failure::new("live scores aren't pushed here"))
    });
    t.run("matchup --watch");
    let all = t.all();
    assert!(all.contains("Tyler Herro"), "{all}");
    assert!(
        all.contains("live scores aren't pushed here: run it again to go on"),
        "{all}"
    );
    // A read that fails, or doesn't read, keeps what is shown and is tried again, a few times.
    let (mut t, stream) = watching();
    let reads = |t: &Term| t.host.calls_of("terminal").len();
    t.host.answer("terminal", |_| Ok(json!("nonsense")));
    t.shell.event(stream, pushed(5));
    t.flush();
    assert!(t
        .all()
        .contains("not read again just now: the answer didn't read"));
    assert_eq!(reads(&t), 2 + 5);
    t.host.answer("terminal", |_| {
        Err(Failure::new("the server is restarting"))
    });
    t.shell.event(stream, pushed(5));
    t.flush();
    let all = t.all();
    assert!(
        all.contains("not read again just now: the server is restarting"),
        "{all}"
    );
    assert!(all.contains("Paint Beasts 412.5 v"), "{all}");
}

#[test]
fn a_category_matchup_counts_categories() {
    let mut t = term();
    t.host.answer("terminal", |_| {
        let mut m = matchup_answer();
        m["you"]["now"] = Value::Null;
        m["you"]["projected"] = Value::Null;
        m["opp"]["now"] = Value::Null;
        m["opp"]["projected"] = Value::Null;
        m["record"] = json!({ "won": 1, "lost": 1, "tied": 1 });
        m["age"] = json!(400);
        m["chance"] = Value::Null;
        m["day"] = Value::Null;
        let cat = |label: &str, you: f64, opp: f64, rate: bool, low: bool, leader: &str| {
            json!({ "key": label, "label": label, "you": you, "opp": opp, "isRate": rate,
                    "lowerIsBetter": low, "leader": leader, "headline": false, "projected": false })
        };
        m["categories"] = json!([
            cat("FG%", 0.4811, 0.467, true, false, "you"),
            cat("TO", 51.0, 44.0, false, true, "opp"),
            cat("AST", 98.0, 98.0, false, false, "tie"),
        ]);
        Ok(m)
    });
    t.run("matchup");
    let all = t.all();
    for row in [
        "  Paint Beasts 1 v Lvl. 9 Ogres 1 · 1 tied   week 10",
        "  games left 21 v 19 · read 7 min ago",
        "  FG%  .481  .467  you",
        "  TO     51    44  them · fewer wins",
        "  AST    98    98  tied",
    ] {
        assert!(all.contains(row), "{row}\n{all}");
    }
}

#[test]
fn roster_letters_the_days_he_plays() {
    let mut t = term();
    t.host.answer("terminal", |a| {
        let them = a["query"]["them"] == json!(true);
        let cell = |state: &str, points: f64| json!({ "state": state, "opp": "@LAL", "points": points, "counts": true });
        Ok(json!({
            "week": { "period": 10, "range": "Dec 21 – 27" }, "team": if them { "Lvl. 9 Ogres" } else { "Paint Beasts" },
            "them": them, "spots": day_tag(),
            "days": [{ "index": 0, "key": "mon", "label": "Mon 12/21", "kind": "past" }, day_tag(),
                     { "index": 2, "key": "wed", "label": "Wed 12/23", "kind": "future" }],
            "rows": [
                { "slot": "C", "group": "active", "player": player("Victor Wembanyama", 1641705, 5104157, "roster"),
                  "days": [cell("final", 55.0), null, cell("upcoming", 56.0)], "left": 1, "worth": 56.0, "season": 55.0,
                  "health": "day to day", "reason": "Calf", "notes": ["protected"] },
                { "slot": "IR", "group": "ir", "player": null, "days": [null, null, null], "left": 0, "worth": null,
                  "season": null, "health": null, "reason": null, "notes": [] }
            ]
        }))
    });
    t.run("roster");
    let all = t.all();
    // Three days fit as columns at 80.
    for row in [
        "  SLOT  PLAYER             POS   MON  TUE◂   WED  LEFT  FPTS",
        "  C     Victor Wembanyama  C    55.0     ·  @LAL     1  56.0  day to day Calf ·",
        "  IR    (open)",
    ] {
        assert!(all.contains(row), "{row}\n{all}");
    }
    t.shell.resize(50, 24);
    t.host.settle();
    let before = t.host.out.borrow().len();
    t.shell.run("roster them");
    t.host.settle();
    let out = t.host.out.borrow()[before..].to_string();
    assert!(
        out.contains("PLAYS") && !out.contains("@LAL"),
        "letters on a narrow screen: {out:?}"
    );
    // A pipe works on the whole table however narrow the screen, watched or not.
    t.host.hold("live");
    for line in ["roster | sort pos", "watch \"roster | sort pos\""] {
        let before = t.host.out.borrow().len();
        t.shell.run(line);
        t.host.settle();
        let out = t.host.out.borrow()[before..].to_string();
        assert!(
            !out.contains("no column") && out.contains("POS"),
            "{line}: {out:?}"
        );
    }
    assert_eq!(
        t.host.calls_of("terminal")[1]["query"],
        json!({ "them": true })
    );
}

fn free_agents_answer() -> Value {
    json!({
        "week": { "period": 10, "range": "Dec 21 – 27" }, "day": day_tag(), "addsFrom": null, "scheduled": false,
        "open": 1, "room": 0, "drop": who("Tyrese Maxey", 1630178),
        "adds": { "used": 2, "kind": "total", "total": 7, "left": 4, "scheduled": 1, "seasonLeft": null },
        "found": 9,
        "rows": [
            { "player": player("Coby White", 1629632, 4395651, "fa"), "opp": "@BOS", "day": 24.0, "week": 48.04,
              "worth": 24.0, "season": 23.0, "plays": [1], "health": null, "waivers": true, "drop": null },
            { "player": player("Luke Kornet", 1628436, 3064560, "fa"), "opp": "LAL", "day": 0.0, "week": -3.0,
              "worth": 18.2, "season": 18.0, "plays": [0, 1], "health": "questionable", "waivers": false, "drop": null }
        ]
    })
}

#[test]
fn free_agents_who_play_a_day() {
    let mut t = term();
    t.host.answer("terminal", |_| Ok(free_agents_answer()));
    t.run("fa tue --pos c --n 2 --waivers");
    assert_eq!(
        t.host.calls_of("terminal"),
        vec![json!({ "teamId": 7, "what": "fa",
                     "query": { "day": 1, "pos": "c", "n": 2, "status": "waivers" } })]
    );
    let all = t.all();
    for row in [
        "  players on waivers at C with a game Tue 12/22, by what each adds Tue, dropping",
        "  #  PLAYER       POS  TEAM  GAME   +TUE  +WEEK  PLAYS  FPTS",
        "  1  Coby White   C    SAS   @BOS  +24.0  +48.0  ·T     24.0  waivers",
        "  2  Luke Kornet  C    SAS   LAL     0.0   −3.0  MT     18.2  questionable",
        "  2 of 9 · 4 of 7 adds left this week, 1 scheduled · add coby white",
    ] {
        assert!(all.contains(row), "{row}\n{all}");
    }
    t.run("fa --hot");
    assert!(t.all().contains("fa: no flag --hot"));
    t.host.answer("terminal", |_| {
        let mut f = free_agents_answer();
        f["rows"] = json!([]);
        f["found"] = json!(0);
        Ok(f)
    });
    t.run("fa tue c");
    assert!(t
        .all()
        .contains("no free agents at C with a game Tue 12/22"));
}

#[test]
fn the_free_agents_say_where_an_add_is_typed() {
    let mut t = term();
    t.host.answer("week", |_| {
        let mut w = week();
        let wed = json!({ "key": "wed", "label": "Wed 12/23", "index": 2, "today": false, "date": "2026-12-23",
                          "kind": "future", "starts": 7, "lineup": [] });
        w["days"].as_array_mut().unwrap().push(wed);
        Ok(w)
    });
    let scheduled = |_: &Value| {
        let mut f = free_agents_answer();
        f["day"] = json!({ "index": 2, "key": "wed", "label": "Wed 12/23", "kind": "future" });
        f["scheduled"] = json!(true);
        Ok(f)
    };
    t.host.answer("terminal", scheduled);
    // The line wraps where the screen ends.
    let says = |t: &mut Term, tail: &str| {
        let all = t.all();
        let one_line = all.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(one_line.contains(tail), "{tail}\n{all}");
    };
    t.run("fa wed");
    says(
        &mut t,
        "· cd wed, then add coby white drop tyrese maxey schedules it",
    );
    t.run("cd tue").run("fa wed");
    says(
        &mut t,
        "· cd ../wed, then add coby white drop tyrese maxey schedules it",
    );
    t.run("cd ../wed").run("fa");
    says(&mut t, "· add coby white drop tyrese maxey schedules it");
    // From a later day's folder an add would wait for that day: tonight's is made outside it.
    t.host.answer("terminal", |_| {
        let mut f = free_agents_answer();
        f["rows"][0]["waivers"] = json!(false);
        Ok(f)
    });
    t.run("fa tue");
    says(
        &mut t,
        "· cd .., then add coby white drop tyrese maxey picks him up",
    );
    // On waivers he can only be claimed, which is for a day of its own.
    t.host.answer("terminal", |_| Ok(free_agents_answer()));
    t.run("fa tue");
    says(
        &mut t,
        "· add coby white drop tyrese maxey --claim claims him",
    );
}

#[test]
fn games_ask_for_a_day_of_the_week_by_its_date() {
    let mut t = term();
    t.host.answer("terminal", |_| {
        Ok(json!({
            "date": "2026-12-22", "label": "Tue 12/22", "day": day_tag(),
            "games": [
                { "id": "1", "away": "LAL", "home": "SAS", "awayScore": 88, "homeScore": 91, "state": "live",
                  "when": "Q3 4:12", "you": [{ "player": who("Victor Wembanyama", 1), "points": 41.5, "counts": true, "health": null }],
                  "opp": [] },
                { "id": "2", "away": "MIA", "home": "BOS", "awayScore": null, "homeScore": null, "state": "pre",
                  "when": "7:30P", "you": [],
                  "opp": [{ "player": who("Derrick White", 3), "points": null, "counts": false, "health": "out" }] }
            ]
        }))
    });
    t.run("games");
    let all = t.all();
    for row in [
        "  Tue 12/22 · 2 games · today",
        "   LAL  88  SAS   91  Q3 4:12  Wembanyama 41.5",
        "   MIA      BOS       7:30P                     White out",
    ] {
        assert!(all.contains(row), "{row}\n{all}");
    }
    t.run("games mon")
        .run("games tomorrow")
        .run("games 12/25")
        .run("cd tue")
        .run("games")
        .run("cd /home")
        .run("games fri");
    let asked: Vec<(Value, Value)> = t
        .host
        .calls_of("terminal")
        .iter()
        .map(|c| (c["teamId"].clone(), c["query"]["when"].clone()))
        .collect();
    let of = |when: Value| (json!(7), when);
    assert_eq!(
        asked,
        vec![
            of(Value::Null),
            of(json!("2026-12-21")),
            of(json!("tomorrow")),
            of(json!("12/25")),
            of(json!("2026-12-22")),
            (Value::Null, json!("fri")),
        ],
        "outside a team, the word is the server's to read"
    );
}

#[test]
fn news_on_a_player_opens_with_his_status() {
    let mut t = term();
    t.host.answer("terminal", |a| {
        let item = json!({ "at": "1:00P", "source": "Rotowire", "kind": "injury",
            "headline": "Wembanyama (calf) questionable", "body": "He missed practice.", "url": "https://news.test/1",
            "players": [{ "name": "Victor Wembanyama", "nba_id": 1641705 }] });
        let one = !a["query"]["player"].is_null();
        let verdict = json!({ "word": "day to day", "day": "Wed 12/23", "why": "Calf",
            "source": "ESPN's injury list", "back": "12/28", "since": "Tue 6:00P" });
        Ok(json!({ "player": null, "verdict": if one { verdict } else { Value::Null }, "items": [item] }))
    });
    t.run("news wembanyama");
    let all = t.all();
    for row in [
        "  Victor Wembanyama  day to day Wed 12/23 · Calf · back 12/28",
        "  1:00P  Wembanyama (calf) questionable  Rotowire",
        "    He missed practice.",
    ] {
        assert!(all.contains(row), "{row}\n{all}");
    }
    assert!(t
        .host
        .out
        .borrow()
        .contains("\x1b]8;;https://news.test/1\x1b\\"));
    t.run("news").run("news --league");
    let all = t.all();
    assert!(all.contains("the latest on your roster"), "{all}");
    assert!(all.contains("the latest on the league"), "{all}");
    let asked = t.host.calls_of("terminal");
    assert_eq!(
        asked[0],
        json!({ "teamId": null, "what": "news", "query": { "player": 1641705 } })
    );
    assert_eq!(asked[1]["teamId"], json!(7));
    assert_eq!(asked[2]["teamId"], Value::Null);
}

#[test]
fn pickups_scheduled_and_lately() {
    let mut t = term();
    t.host.answer("terminal", |_| {
        Ok(json!({
            "week": { "period": 10, "range": null },
            "adds": { "used": 2, "kind": "total", "total": 7, "left": 1, "scheduled": 1, "seasonLeft": 3 },
            "waiting": [{ "id": 4, "day": "Thu 12/24", "add": who("Coby White", 1), "team": "CHI",
                          "drop": who("Tyrese Maxey", 2), "status": "pending", "at": null,
                          "note": "waiting: he's on waivers", "lane": false }],
            "done": [{ "id": 3, "day": "Sun 12/20", "add": who("Luke Kornet", 3), "team": null, "drop": null,
                       "status": "failed", "at": null, "note": "too many tries", "lane": true }]
        }))
    });
    t.run("pickups");
    let all = t.all();
    for row in [
        "  Thu 12/24  Coby White CHI  Tyrese Maxey  now    waiting: he's on waivers",
        "  Sun 12/20  Luke Kornet  nobody  ·     failed · too many tries · stream lane",
        "  cancel white calls one off",
        "  1 of 7 adds left this week, 1 scheduled",
    ] {
        assert!(all.contains(row), "{row}\n{all}");
    }
    assert_eq!(
        t.host.calls_of("terminal"),
        vec![json!({ "teamId": 7, "what": "pickups", "query": {} })]
    );
}

#[test]
fn today_names_the_command_that_makes_each_move() {
    let mut t = term();
    t.host.answer("terminal", |_| {
        Ok(json!({
            "day": "Tue 12/22",
            "moves": [
                { "kind": "ir_in", "title": "Move Tyrese Maxey to IR", "detail": "OUT · frees PG", "write": "ir",
                  "player": { "name": "Tyrese Maxey", "nba_id": 2, "espn_id": 3 }, "other": null },
                { "kind": "start", "title": "Start Derrick White", "detail": "@ LAL · 9:30P · UT", "write": "swap",
                  "player": { "name": "Derrick White" }, "other": { "name": "Josh Hart" } },
                { "kind": "start", "title": "Start Cam Johnson", "detail": null, "write": "auto",
                  "player": { "name": "Cam Johnson" }, "other": null },
                { "kind": "ir_out", "title": "Move Kawhi Leonard off IR", "detail": "Healthy · your roster is full",
                  "write": null, "player": { "name": "Kawhi Leonard" }, "other": null },
                { "kind": "add_drop", "title": "Drop Walker Kessler, pick up Ausar Thompson", "detail": null,
                  "write": "add", "player": { "name": "Ausar Thompson" }, "other": { "name": "Walker Kessler" } }
            ],
            "idle": ["Cam Thomas"], "adds_blocked": null, "no_pool": false
        }))
    });
    t.run("today");
    let all = t.all();
    for row in [
        "  Paint Beasts   today · Tue 12/22",
        "  Move Tyrese Maxey to IR  OUT · frees PG",
        "    ❯ ir tyrese maxey",
        "  Start Derrick White  @ LAL · 9:30P · UT",
        "    ❯ swap derrick white josh hart",
        "    ❯ auto",
        "  Move Kawhi Leonard off IR  Healthy · your roster is full",
        "    ❯ add ausar thompson drop walker kessler",
        "  a game today and no spot to play it: Cam Thomas",
    ] {
        assert!(all.contains(row), "{row}\n{all}");
    }
    assert_eq!(
        t.host.calls_of("terminal"),
        vec![json!({ "teamId": 7, "what": "today", "query": {} })]
    );
    // Typed in another day's folder they would change that day: it says how to get out of it first.
    let first = "a command works on the day you're in, so for today cd .. first";
    assert!(!all.contains(first), "{all}");
    t.run("cd tue").run("today");
    assert!(!t.all().contains(first), "{}", t.all());
    t.run("cd ../mon").run("today");
    assert!(t.all().contains(first), "{}", t.all());
    // The day has turned since the shell read the week: the folder it calls today is yesterday's.
    t.host.answer("terminal", |_| {
        Ok(json!({ "day": "Wed 12/23", "moves": [
            { "kind": "start", "title": "Start Derrick White at G", "write": "start",
              "player": who("Derrick White", 1628401) }] }))
    });
    t.run("clear").run("cd ../tue").run("today");
    assert!(t.all().contains(first), "{}", t.all());

    t.host.answer("terminal", |_| {
        Ok(json!({ "day": "Tue 12/22", "adds_blocked": "Every add is used (7 of 7)" }))
    });
    t.run("today");
    let all = t.all();
    assert!(
        all.contains("  nothing to do: your best lineup is in"),
        "{all}"
    );
    assert!(
        all.contains("  no pickup to offer: every add is used (7 of 7)"),
        "{all}"
    );
}

fn planned_move(name: &str, role: &str, from: &str, to: &str) -> Value {
    json!({ "who": who(name, 5), "role": role, "from": from, "to": to, "game": "@LAL 7:30P", "status": null,
            "proj": 31.25, "hasGame": true })
}

#[test]
fn auto_plans_a_day_or_the_week() {
    let mut t = term();
    t.host.answer("plan", |a| {
        let mv = |n: &str| planned_move(n, "start", "BE", "G");
        let days = json!([{ "day": "Tue 12/22", "moves": [mv("Derrick White"), planned_move("Josh Hart", "bench", "G", "BE")] },
                          { "day": "Wed 12/23", "moves": [mv("Tyrese Maxey")] }]);
        let week = a["op"]["week"] == json!(true);
        Ok(json!({ "plan": {
            "id": 9, "kind": "lineup", "team": "Paint Beasts", "gain": 12.0,
            "day": if week { Value::Null } else { json!("Tue 12/22") },
            "moves": if week { json!([]) } else { json!([mv("Derrick White")]) },
            "days": if week { days } else { json!([]) },
        } }))
    });
    t.run("auto --dry");
    let all = t.all();
    for row in [
        "  Paint Beasts · lineup · Tue 12/22",
        "  ↑  Derrick White  BE → G  @LAL 7:30P",
        "  +12.0 to your week, as projected",
        "  --dry · nothing sent",
    ] {
        assert!(all.contains(row), "{row}\n{all}");
    }
    t.run("auto week --dry");
    let all = t.all();
    for row in [
        "  Paint Beasts · lineups · 2 days",
        "  Tue 12/22  ↑  Derrick White  BE → G  @LAL 7:30P",
        "             ↓  Josh Hart      G → BE  @LAL 7:30P",
        "  Wed 12/23  ↑  Tyrese Maxey   BE → G  @LAL 7:30P",
    ] {
        assert!(all.contains(row), "{row}\n{all}");
    }
    t.run("cd tue")
        .run("auto --dry")
        .run("auto mon --dry")
        .run("auto week --dry");
    let asked: Vec<Value> = t.host.calls_of("plan");
    let asked: Vec<(Value, Value)> = asked
        .iter()
        .map(|c| (c["day"].clone(), c["op"].clone()))
        .collect();
    let day = |d: Value| (d, json!({ "kind": "auto", "week": false }));
    let week = |d: Value| (d, json!({ "kind": "auto", "week": true }));
    assert_eq!(
        asked,
        vec![
            day(Value::Null),
            week(Value::Null),
            day(json!(1)),
            day(json!(0)),
            week(json!(1))
        ]
    );
    t.run("auto fri").run("auto tue wed").run("auto --now");
    let all = t.all();
    assert!(all.contains("auto: no day fri this week"), "{all}");
    assert!(
        all.contains("auto: a day or week: help auto says what it takes"),
        "{all}"
    );
    assert!(all.contains("auto: no flag --now"), "{all}");
    assert_eq!(t.host.calls_of("plan").len(), 5);
}

#[test]
fn ir_is_planned_and_sent() {
    let mut t = term();
    t.host.answer("plan", |a| {
        assert_eq!(a["op"], json!({ "kind": "ir", "p": 4431678 }));
        Ok(json!({ "plan": { "id": 9, "kind": "lineup", "team": "Paint Beasts", "day": "Tue 12/22", "gain": 0.0,
                             "moves": [planned_move("Tyrese Maxey", "move", "PG", "IR")] } }))
    });
    t.host.answer("send", |_| {
        Ok(json!({ "ok": true, "message": "ESPN has it", "ms": 900 }))
    });
    t.run("ir maxey -y");
    let all = t.all();
    assert!(all.contains("  →  Tyrese Maxey  PG → IR"), "{all}");
    assert!(all.contains("  ✓ sent · ESPN has it · 0.9 s"), "{all}");
}

#[test]
fn cancel_names_a_pickup_that_waits() {
    let mut t = term();
    let row = |id: i64, name: &str, day: &str| {
        json!({ "id": id, "day": day, "add": who(name, id), "team": "CHI", "drop": who("Tyrese Maxey", 2),
                "status": "pending", "at": null, "note": null, "lane": false })
    };
    let rows = json!([
        row(4, "Coby White", "Thu 12/24"),
        row(5, "Luke Kornet", "Fri 12/25"),
        row(6, "Coby White", "Sat 12/26")
    ]);
    t.host
        .answer("terminal", move |_| Ok(json!({ "waiting": rows.clone() })));
    t.host.answer("plan", |a| {
        assert_eq!(a["op"], json!({ "kind": "cancel", "pickup": 4 }));
        Ok(
            json!({ "plan": { "id": 9, "kind": "cancel", "team": "Paint Beasts", "day": "Thu 12/24", "moves": [],
                             "add": { "who": who("Coby White", 4) }, "drop": { "who": who("Tyrese Maxey", 2) } } }),
        )
    });
    t.host.answer("send", |_| {
        Ok(json!({ "ok": true, "message": "called off: nothing goes to ESPN", "ms": 40 }))
    });
    t.run("cancel");
    assert!(t
        .all()
        .contains("cancel: which one? Coby White (Thu 12/24), Luke Kornet (Fri 12/25)"));
    t.run("cancel wembanyama");
    assert!(t
        .all()
        .contains("cancel: no pickup waiting for a player named \"wembanyama\""));
    t.run("cancel white");
    let all = t.all();
    for row in [
        "  Paint Beasts · cancel the pickup for Thu 12/24",
        "  Coby White    isn't picked up",
        "  Tyrese Maxey  stays",
        "  Call it off? [y/N]",
    ] {
        assert!(all.contains(row), "{row}\n{all}");
    }
    assert!(!all.contains("to your week"), "{all}");
    t.keys("y\r");
    assert!(
        t.all()
            .contains("  ✓ done · called off: nothing goes to ESPN"),
        "{}",
        t.all()
    );
    t.host
        .answer("terminal", |_| Ok(json!({ "waiting": [], "done": [] })));
    t.run("cancel white");
    assert!(t
        .all()
        .contains("cancel: no pickup is waiting: nothing to call off"));
}

#[test]
fn a_teams_command_outside_a_team_says_so() {
    let mut t = term();
    t.run("cd ~");
    for cmd in ["today", "matchup", "roster", "fa", "pickups"] {
        t.run(cmd);
        assert!(
            t.all().contains(&format!("{cmd}: that needs a team")),
            "{cmd}"
        );
    }
    assert!(t.host.calls_of("terminal").is_empty());
    // What the server can't answer is said in its words.
    t.host
        .answer("terminal", |_| Err(Failure::new("no night named someday")));
    t.run("games someday");
    assert!(t.all().contains("games: no night named someday"));
    t.run("cd /paint-beasts").run("roster mine please");
    assert!(t
        .all()
        .contains("roster: don't know \"please\": help roster says what it takes"));
}

#[test]
fn tab_knows_what_each_takes() {
    let mut t = term();
    // The week's days, then flags once `-` is typed; a day on the line isn't offered again.
    t.keys("fa ").keys("\t");
    let all = t.all();
    assert!(
        all.contains("mon") && all.contains("Tue 12/22 · today"),
        "{all}"
    );
    t.keys("\x15").keys("fa tu").keys("\t");
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯ fa tue");
    t.keys("--w").keys("\t");
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯ fa tue --waivers");
    t.keys("\x15").keys("auto we").keys("\t");
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯ auto week");
    t.keys("-").keys("\t");
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯ auto week --dry");
    t.keys("\x15").keys("roster ").keys("\t");
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯ roster them");
    t.keys("\x15").keys("games tom").keys("\t");
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯ games tomorrow");
}

// ---------------------------------------------------------------------------
// In your own terminal
// ---------------------------------------------------------------------------

/// The world as `cv` says it: your teams, signed in, no page.
fn cv_world() -> WorldIn {
    WorldIn {
        page: None,
        ..world()
    }
}

/// `cv`, in a team's folder.
fn cv(init: Init) -> Term {
    let mut t = Term::cli(Init {
        cwd: init.cwd.clone().or(Some(vec!["paint-beasts".into()])),
        ..init
    });
    t.host.answer("week", |_| Ok(week()));
    t.shell.set_world(cv_world());
    t.flush();
    t
}

#[test]
fn cv_starts_where_the_prompt_was_left() {
    let mut t = cv(Init::default());
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯");
    assert!(t.all().contains("⌃D quits"));
    // The first time, among your teams.
    let mut t = Term::cli(Init::default());
    t.shell.set_world(cv_world());
    t.flush();
    assert_eq!(t.cursor_row().1, "/ ❯");
}

#[test]
fn cv_has_its_own_ways_in_and_out() {
    let mut t = cv(Init::default());
    t.host.answer("whoami", |_| {
        Ok(json!({ "email": "james@example.com", "name": "macbook (macOS)" }))
    });
    t.run("cv whoami");
    let all = t.all();
    assert!(
        all.contains("james@example.com · this terminal is \"macbook (macOS)\""),
        "{all}"
    );
    t.run("help");
    assert!(t.all().contains("sign-in    login logout whoami"));
    t.run("help --all");
    assert!(t.all().contains("sign this terminal out"));
    t.keys("log\t");
    assert!(t.cursor_row().1.ends_with("❯ login"), "{:?}", t.screen());
    t.keys("\r").keys("\r");
    t.run("exit");
    t.keys("\x04");
    assert_eq!(
        t.host.calls_of("exit"),
        vec![
            json!({ "code": 0, "then": "login" }),
            json!({ "code": 0, "then": null }),
            json!({})
        ]
    );
    // The pane is signed in as the app is.
    let mut t = term();
    t.run("whoami").run("login");
    let all = t.all();
    assert!(all.contains("command not found: whoami"), "{all}");
    assert!(all.contains("command not found: login"), "{all}");
}

#[test]
fn cv_prints_the_address_it_opens() {
    let mut t = cv(Init::default());
    t.host.answer("nav", |_| {
        Ok(json!({ "url": "https://cv.test/week?team=7" }))
    });
    t.run("nav");
    assert!(t.all().contains("  https://cv.test/week?team=7"));
    // Your own scrollback is more than cv's: clear leaves it.
    let from = t.host.out.borrow().len();
    t.keys("\x0c");
    let codes = t.host.out.borrow()[from..].to_string();
    assert!(
        codes.contains("\x1b[2J") && !codes.contains("\x1b[3J"),
        "{codes:?}"
    );
}

#[test]
fn teams_that_cant_be_read_are_asked_for_again() {
    let failed = || WorldIn {
        teams: None,
        failed: Some("can't reach Court Vision".into()),
        ..cv_world()
    };
    let mut t = Term::cli(Init::default());
    t.shell.set_world(failed());
    t.run("cd paint-beasts");
    assert_eq!(t.host.calls_of("teams").len(), 1);
    assert!(t.all().contains("reading your teams…"), "{}", t.all());
    // They still can't: the command says why, not that you have no such team.
    t.shell.set_world(failed());
    t.flush();
    let all = t.all();
    assert!(all.contains("cd: can't reach Court Vision"), "{all}");
    assert!(!all.contains("no team"), "{all}");
    // The next command asks again, and this time they come.
    t.run("cd paint-beasts");
    t.shell.set_world(cv_world());
    t.flush();
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯");
    assert_eq!(t.host.calls_of("teams").len(), 2);
}

#[test]
fn a_line_on_its_own_prints_and_ends() {
    let once = || Init {
        once: true,
        batch: true,
        history: vec!["ls".into()],
        ..Init::default()
    };
    let ran = |line: &str| {
        let mut t = cv(once());
        t.host.answer("search", |_| Ok(json!({ "players": [] })));
        t.host.answer("games", |_| {
            Ok(json!({ "date": "2026-12-22", "games": [super::plays::tests::game(super::plays::tests::GAME, "SAS", "DAL", "final")] }))
        });
        t.host.answer("game_plays", |_| {
            Ok(json!({ "rev": 4, "final": true, "plays": [super::plays::tests::board(3)] }))
        });
        t.host.answer("plan", |_| {
            Ok(json!({ "plan": { "id": 3, "kind": "drop", "team": "Paint Beasts", "drop": { "who": { "name": "Tyrese Maxey" } } } }))
        });
        t.host
            .answer("send", |_| Ok(json!({ "ok": true, "message": "gone" })));
        t.shell.run(line);
        t.flush();
        t
    };
    let mut t = ran("cat tue");
    let out = t.host.out.borrow().clone();
    // No prompt, no welcome, nothing moved or erased: what a pipe can hold.
    assert!(
        !out.contains('❯') && !out.contains("help lists") && !out.contains("reading"),
        "{out:?}"
    );
    assert!(
        !out.contains("\x1b[J") && !out.contains("\x1b[?"),
        "{out:?}"
    );
    assert!(t.all().contains("Victor Wembanyama"), "{}", t.all());
    assert_eq!(t.host.calls_of("exit"), vec![json!({ "code": 0 })]);
    assert!(t.host.calls_of("persist").is_empty(), "no line to remember");

    let code = |t: &Term| t.host.calls_of("exit")[0]["code"].clone();
    assert_eq!(code(&ran("stats nobody")), json!(1));
    // Nothing found is nothing printed, as `grep` has it: the next program counts what it is given.
    for line in ["plays spurs | grep dunk", "plays spurs blocks | grep dunk"] {
        let mut t = ran(line);
        assert_eq!((t.all().trim(), code(&t)), ("", json!(1)), "{line}");
    }
    assert_eq!(code(&ran("ls sat")), json!(1));
    assert_eq!(code(&ran("frobnicate")), json!(127));
    assert_eq!(code(&ran("")), json!(0));
    assert_eq!(code(&ran("clear")), json!(0));

    // Nobody to ask: a write says so and sends nothing, unless it was told to.
    let mut t = ran("drop maxey");
    assert!(t.all().contains("not sent · nobody to ask here"));
    assert!(t.host.calls_of("send").is_empty());
    assert_eq!(
        t.host.calls_of("forget"),
        vec![json!({ "id": 3, "teamId": 7 })]
    );
    assert_eq!(code(&t), json!(1));
    let t = ran("drop maxey -y");
    assert_eq!(t.host.calls_of("send").len(), 1);
    assert_eq!(code(&t), json!(0));
}

#[test]
fn a_line_on_its_own_can_ask() {
    let mut t = cv(Init {
        once: true,
        ..Init::default()
    });
    t.host.answer("plan", |_| {
        Ok(json!({ "plan": { "id": 3, "kind": "drop", "team": "Paint Beasts" } }))
    });
    t.shell.run("drop maxey");
    t.flush();
    assert_eq!(t.cursor_row().1, "  Send to ESPN? [y/N]");
    t.keys("n\r");
    assert_eq!(t.host.calls_of("exit"), vec![json!({ "code": 1 })]);
    // ⌃C on a line of its own is a command stopped.
    let mut t = cv(Init {
        once: true,
        ..Init::default()
    });
    t.host.hold("week");
    t.shell.run("ls");
    t.keys("\x03");
    assert_eq!(t.host.calls_of("exit"), vec![json!({ "code": 130 })]);
    // So is ⌃C at the question, and in a view; q leaves one as it should.
    for (line, keys, code) in [
        ("drop maxey", "\x03", 130),
        ("view wembanyama", "\x03", 130),
        ("view wembanyama", "q", 0),
    ] {
        let mut t = cv(Init {
            once: true,
            ..Init::default()
        });
        t.host.answer("plan", |_| {
            Ok(json!({ "plan": { "id": 3, "kind": "drop", "team": "Paint Beasts" } }))
        });
        t.host.answer("stats", |_| {
            Ok(json!({ "id": 1641705, "name": "Victor Wembanyama", "team": "SAS", "games_played": 0 }))
        });
        t.shell.run(line);
        t.flush();
        assert!(t.host.calls_of("exit").is_empty(), "{line} waits for a key");
        t.keys(keys);
        assert_eq!(
            t.host.calls_of("exit"),
            vec![json!({ "code": code })],
            "{line}"
        );
    }
}

#[test]
fn a_terminal_that_wrapped_the_prompt_already_is_drawn_once() {
    let mut t = cv(Init::default());
    t.keys(&format!("stats {}", "wembanyama ".repeat(4).trim_end()));
    // 21 cells of prompt and 49 typed: one row of 70, which 40 columns wrap into two, and the
    // caret onto the second.
    let from = t.host.out.borrow().len();
    t.shell.resize(40, 24);
    let codes = t.host.out.borrow()[from..].to_string();
    assert!(codes.starts_with("\x1b[1A\r\x1b[J"), "{codes:?}");
    // Wider again: the two rows it drew itself stay two until it draws them as one.
    let from = t.host.out.borrow().len();
    t.shell.resize(80, 24);
    let codes = t.host.out.borrow()[from..].to_string();
    assert!(codes.starts_with("\x1b[1A\r\x1b[J"), "{codes:?}");
}

#[test]
fn a_watched_matchup_ends_once_its_last_read_is_in() {
    // The night's last push is a game's end, and the read it asks for fails: tried again, it ends.
    let (mut t, stream) = watching();
    let tries = std::rc::Rc::new(std::cell::Cell::new(0));
    let seen = tries.clone();
    t.host.answer("terminal", move |_| {
        seen.set(seen.get() + 1);
        match seen.get() {
            1 => Err(Failure::new("the server is restarting")),
            _ => Ok(matchup_at(52.0, 0, 0)),
        }
    });
    let over = json!({ "event": "final", "data": { "games": [], "lines": [] } });
    t.shell.event(stream, over.clone());
    t.flush();
    assert_eq!(tries.get(), 2);
    assert!(t.all().contains("today's games are over"), "{}", t.all());

    // A push while the last read is out is read too before it says so.
    let (mut t, stream) = watching();
    t.host.hold("terminal");
    t.shell.event(stream, over);
    t.shell.event(stream, pushed(5));
    t.flush();
    t.host.answer("terminal", |_| Ok(matchup_at(53.0, 0, 0)));
    t.host.release("terminal", Ok(matchup_at(52.0, 0, 0)));
    t.flush();
    let all = t.all();
    assert!(all.contains("Paint Beasts 424.0 v"), "{all}");
    assert!(all.contains("today's games are over"), "{all}");
}

#[test]
fn a_line_that_cannot_watch_ends_with_1() {
    let mut t = Term::cli(Init {
        once: true,
        ..Init::default()
    });
    t.host.answer("week", |_| Ok(week()));
    t.host.answer("terminal", |_| Ok(matchup_at(41.5, 1, 6)));
    t.host.answer("live", |_| {
        Err(Failure::new("live scores aren't pushed here"))
    });
    t.shell.set_world(world());
    t.shell.run("matchup --watch");
    t.flush();
    assert_eq!(
        t.host.calls_of("exit").last(),
        Some(&json!({ "code": 1 })),
        "{}",
        t.all()
    );
}

/// What Dime's answer streams for a chip: a proposal block, as the AI desk reads it.
fn chip(id: i64, kind: &str, state: &str, summary: &str) -> Value {
    json!({ "event": "block", "data": {
        "type": "proposal", "id": format!("p{id}"), "proposal_id": id, "state": state, "kind": kind,
        "team_id": 7, "summary": summary, "reason": "He plays four times this week."
    }})
}

fn chip_plan(id: i64) -> Value {
    json!({ "plan": { "id": id, "kind": "lineup", "team": "Paint Beasts", "day": "Tue 12/22", "gain": 4.25,
        "moves": [
            { "who": { "name": "Victor Wembanyama", "nbaId": 1641705, "espnId": 5104157 }, "role": "start", "from": "BE", "to": "C", "game": "v LAL", "proj": 41.5, "hasGame": true }
        ] } })
}

/// Dime's answer, streamed to its end, for the chips in `blocks`.
fn answer_with(t: &mut Term, blocks: Vec<Value>) {
    t.host.answer("dime_new", |_| Ok(json!({ "id": 44 })));
    t.host.hold("dime_turn");
    t.run("dime who should start");
    let stream = t.host.calls_of("dime_turn")[0]["stream"].as_u64().unwrap() as u32;
    t.shell.event(stream, json!({ "event": "_sent" }));
    t.shell.event(stream, json!({ "event": "_open" }));
    t.shell.event(
        stream,
        json!({ "event": "text", "data": { "delta": "Start Wemby tonight." } }),
    );
    for b in blocks {
        t.shell.event(stream, b);
    }
    t.flush();
    assert!(
        t.host.calls_of("plan").is_empty(),
        "nothing is planned while Dime writes"
    );
    t.shell.event(stream, json!({ "event": "done", "data": { "outcome": "ok", "cost_usd": 0.01, "duration_ms": 3000 } }));
    t.host.release("dime_turn", Ok(Value::Null));
    t.flush();
}

#[test]
fn dimes_moves_are_asked_in_turn_once_its_answer_ends() {
    let mut t = term();
    t.host.answer("plan", |args| {
        assert_eq!((&args["teamId"], &args["day"]), (&json!(7), &json!(null)));
        assert_eq!(args["op"]["kind"], json!("chip"));
        assert_eq!(args["op"]["bench"], json!(false), "the plan says who sits");
        match args["op"]["proposal"].as_i64() {
            Some(81) => Ok(chip_plan(5)),
            _ => Err(Failure::new("This chip was dismissed.")),
        }
    });
    t.host.answer("send", |_| {
        Ok(json!({ "ok": true, "message": "ESPN has it", "ms": 900 }))
    });
    answer_with(
        &mut t,
        vec![
            chip(
                81,
                "lineup",
                "proposed",
                "Start Victor Wembanyama at C on Tue",
            ),
            chip(
                82,
                "transaction",
                "proposed",
                "Add Coby White, drop Tyrese Maxey, now",
            ),
            chip(83, "steer", "proposed", "Keep Wemby through Sunday"),
            chip(84, "lineup", "sent", "Bench Tyrese Maxey on Mon"),
            chip(
                81,
                "lineup",
                "proposed",
                "Start Victor Wembanyama at C on Tue",
            ),
        ],
    );
    let all = t.all();
    assert!(
        all.contains("◆ Start Victor Wembanyama at C on Tue · proposed"),
        "{all}"
    );
    assert!(
        all.contains("◆ Keep Wemby through Sunday · apply it on the AI desk"),
        "{all}"
    );
    assert!(all.contains("◆ Bench Tyrese Maxey on Mon · sent"), "{all}");
    assert!(
        all.contains("◆ 1 of 2 · Start Victor Wembanyama at C on Tue"),
        "{all}"
    );
    assert!(all.contains("Paint Beasts · lineup · Tue 12/22"), "{all}");
    assert_eq!(t.cursor_row().1, "  Send to ESPN? [y/N]");
    assert_eq!(t.host.calls_of("plan").len(), 1, "one at a time");
    assert!(
        t.host.calls_of("send").is_empty(),
        "nothing goes before the y"
    );
    t.run("y");
    let all = t.all();
    assert!(all.contains("✓ sent · ESPN has it · 0.9 s"), "{all}");
    assert_eq!(
        t.host.calls_of("send"),
        vec![json!({ "id": 5, "teamId": 7 })]
    );
    // The next is refused by the server (dismissed since): said, and the prompt comes back.
    assert!(
        all.contains("◆ 2 of 2 · Add Coby White, drop Tyrese Maxey, now"),
        "{all}"
    );
    assert!(all.contains("dime: This chip was dismissed."), "{all}");
    let plans: Vec<Value> = t
        .host
        .calls_of("plan")
        .iter()
        .map(|a| a["op"]["proposal"].clone())
        .collect();
    assert_eq!(
        plans,
        vec![json!(81), json!(82)],
        "each chip once, steering and sent ones never"
    );
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯");
}

#[test]
fn a_no_at_one_of_dimes_moves_asks_the_next_and_ctrl_c_stops_them() {
    let mut t = term();
    t.host.answer("plan", |args| {
        Ok(chip_plan(args["op"]["proposal"].as_i64().unwrap()))
    });
    let three = || {
        vec![
            chip(
                91,
                "lineup",
                "proposed",
                "Start Victor Wembanyama at C on Tue",
            ),
            chip(
                92,
                "scheduled",
                "proposed",
                "Add Coby White on Wed, drop Tyrese Maxey",
            ),
            chip(93, "lineup", "proposed", "Bench Tyrese Maxey on Thu"),
        ]
    };
    answer_with(&mut t, three());
    t.run("");
    let all = t.all();
    assert!(all.contains("not sent"), "{all}");
    assert!(
        all.contains("◆ 2 of 3 · Add Coby White on Wed, drop Tyrese Maxey"),
        "{all}"
    );
    t.keys("\x03");
    let all = t.all();
    assert!(
        all.contains("the rest aren't asked: they wait on the AI desk"),
        "{all}"
    );
    assert!(!all.contains("◆ 3 of 3"), "{all}");
    assert!(t.host.calls_of("send").is_empty());
    let forgot: Vec<Value> = t
        .host
        .calls_of("forget")
        .iter()
        .map(|a| a["id"].clone())
        .collect();
    assert_eq!(forgot, vec![json!(91), json!(92)]);
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯");
}

#[test]
fn ctrl_c_stops_the_next_of_dimes_moves_after_one_was_sent() {
    let mut t = term();
    t.host.answer("plan", |args| {
        Ok(chip_plan(args["op"]["proposal"].as_i64().unwrap()))
    });
    t.host.answer("send", |_| {
        Ok(json!({ "ok": true, "message": "", "ms": 400 }))
    });
    answer_with(
        &mut t,
        vec![
            chip(
                95,
                "lineup",
                "proposed",
                "Start Victor Wembanyama at C on Tue",
            ),
            chip(96, "lineup", "proposed", "Bench Tyrese Maxey on Thu"),
        ],
    );
    // The send holds ⌃C; the next plan, still waiting, must not.
    t.host.hold("plan");
    t.run("y");
    assert_eq!(t.host.calls_of("send").len(), 1);
    assert!(t.all().contains("◆ 2 of 2 · Bench Tyrese Maxey on Thu"));
    t.keys("\x03");
    let s = t.screen();
    assert!(!s.iter().any(|r| r.contains("planning…")), "{s:?}");
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯");
}

// ---------------------------------------------------------------------------
// Pipes, and the names a Unix shell has
// ---------------------------------------------------------------------------

/// The free agents with one of them a guard, and nothing else to tell them apart but numbers.
fn fa_term() -> Term {
    let mut t = term();
    t.host.answer("terminal", |a| match a["what"].as_str() {
        Some("fa") => {
            let mut f = free_agents_answer();
            f["rows"][0]["player"]["pos"] = json!("SG");
            Ok(f)
        }
        _ => Ok(matchup_answer()),
    });
    t.flush();
    t
}

#[test]
fn a_pipe_picks_the_rows_of_a_table() {
    let mut t = fa_term();
    let mut out = |line: &str| {
        t.run("clear").run(line);
        let s = t.screen();
        s[1..s.len() - 1].join("\n")
    };
    let centers = out("fa | grep C");
    assert!(
        centers.contains("PLAYER") && centers.contains("Luke Kornet"),
        "{centers}"
    );
    assert!(!centers.contains("Coby White"), "{centers}");
    let not = out("fa | grep -v kornet");
    assert!(
        not.contains("Coby White") && !not.contains("Kornet"),
        "{not}"
    );
    // By a column as it is headed, highest first; then the first of them alone.
    let by = out("fa | sort -r fpts");
    assert!(by.find("Coby") < by.find("Kornet"), "{by}");
    let by = out("fa | sort fpts");
    assert!(by.find("Kornet") < by.find("Coby"), "{by}");
    let one = out("fa | sort fpts | head -1");
    assert!(one.contains("Kornet") && !one.contains("Coby"), "{one}");
    assert_eq!(out("fa | wc -l"), "2");
    // What can't be read says why, and reads nothing.
    let reads = t.host.calls_of("terminal").len();
    let said = |t: &mut Term, line: &str, why: &str| {
        t.run("clear").run(line);
        let s = t.screen().join("\n");
        assert!(s.contains(why), "{line}\n{s}");
    };
    said(
        &mut t,
        "fa | cut -f1",
        "cv: | takes grep, sort, head, tail or wc: cut isn't one",
    );
    said(&mut t, "fa |", "nothing after the |");
    said(&mut t, "fa | grep", "grep: for what?");
    assert_eq!(t.host.calls_of("terminal").len(), reads);
    // An error isn't piped: it is on the screen as it is without a pipe.
    said(&mut t, "fa --hot | wc -l", "fa: no flag --hot");
}

#[test]
fn a_write_is_not_piped() {
    let mut t = term();
    t.host.answer("plan", |_| {
        Ok(
            json!({ "plan": { "id": 9, "kind": "lineup", "team": "Paint Beasts", "day": "Tue 12/22",
                             "moves": [planned_move("Victor Wembanyama", "bench", "C", "BE")] } }),
        )
    });
    // The question would be lost in the pipe, and what a filter leaves out could be that it was sent.
    for line in [
        "bench wemby | head",
        "rm -f wemby | wc -l",
        "at mon bench wemby -y | head",
    ] {
        t.run("clear").run(line);
        let s = t.screen().join("\n");
        assert!(s.contains("asks before it sends"), "{s}");
    }
    assert!(t.host.calls_of("plan").is_empty());
    t.run("bench wemby --dry | head");
    assert!(t.all().contains("C → BE"), "{}", t.all());
    assert!(t.host.calls_of("send").is_empty());
}

#[test]
fn unix_names_run_what_they_mean() {
    let mut t = term();
    t.host.answer("plan", |a| {
        Ok(json!({ "plan": { "id": 9, "kind": a["op"]["kind"], "team": "Paint Beasts", "day": "Tue 12/22",
                             "moves": [planned_move("Victor Wembanyama", "bench", "C", "BE")] } }))
    });
    t.host.answer("send", |_| Ok(json!({ "ok": true })));
    let op = |t: &Term| t.host.calls_of("plan").last().map(|a| a["op"].clone());
    // A plan and its question, as `drop` prints them; `-f` sends without asking.
    t.run("rm wemby");
    assert_eq!(op(&t), Some(json!({ "kind": "drop", "p": 5104157 })));
    assert!(t.cursor_row().1.contains("Send to ESPN? [y/N]"));
    t.keys("n\r");
    assert!(t.host.calls_of("send").is_empty());
    t.run("rm -f wemby");
    assert_eq!(t.host.calls_of("send").len(), 1);

    for (line, wants) in [
        (
            "mv wemby bench --dry",
            json!({ "kind": "bench", "p": 5104157 }),
        ),
        ("mv maxey ir --dry", json!({ "kind": "ir", "p": 4431678 })),
        (
            "mv maxey wemby --dry",
            json!({ "kind": "swap", "a": 4431678, "b": 5104157 }),
        ),
        // An open spot, and one somebody has.
        (
            "mv maxey G --dry",
            json!({ "kind": "move", "p": 4431678, "slot": "G" }),
        ),
        (
            "mv maxey C --dry",
            json!({ "kind": "swap", "a": 4431678, "b": 5104157 }),
        ),
    ] {
        t.run(line);
        assert_eq!(op(&t), Some(wants), "{line}\n{}", t.all());
    }
    assert_eq!(t.host.calls_of("send").len(), 1, "--dry sends nothing");
    t.run("mv wemby");
    assert!(t.all().contains("mv: who, and where?"));
    t.run("git push");
    assert!(t.all().contains("git push means nothing here"));
    t.run("man rm");
    assert!(t.all().contains("let a player go: drop"), "{}", t.all());
}

#[test]
fn at_runs_a_command_on_another_day() {
    let mut t = term();
    t.host.answer("plan", |_| {
        Ok(json!({ "plan": { "id": 9, "kind": "lineup", "team": "Paint Beasts", "day": "Mon 12/21", "moves": [] } }))
    });
    t.run("at mon bench wemby --dry");
    assert_eq!(
        t.host.calls_of("plan").last().unwrap()["day"],
        json!(0),
        "{}",
        t.all()
    );
    t.run("clear").run("at mon cat");
    let s = t.screen().join("\n");
    assert!(s.contains("Mon 12/21 · played"), "{s}");
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯", "the prompt stays");
    t.run("at fri cat").run("at").run("at mon");
    let all = t.all();
    for why in ["at: when, and what?", "at: mon what?"] {
        assert!(all.contains(why), "{why}\n{all}");
    }
}

#[test]
fn who_is_on_now() {
    let mut t = term();
    t.host.answer("terminal", |_| Ok(matchup_at(41.5, 1, 6)));
    t.run("who");
    let all = t.all();
    assert!(
        all.contains("Victor Wembanyama") && all.contains("41.5"),
        "{all}"
    );
    assert!(!all.contains("Tyler Herro"), "his game isn't on: {all}");
}

#[test]
fn watch_runs_a_command_again_when_the_scores_change() {
    let mut t = term();
    t.host.hold("live");
    let reads = |t: &Term| t.host.calls_of("week").len();
    t.run("watch cat .");
    let stream = t.host.calls_of("live")[0]["stream"].as_u64().unwrap() as u32;
    t.shell.event(stream, json!({ "event": "_up" }));
    t.flush();
    let s = t.screen().join("\n");
    assert!(s.contains("watch cat . · ● live · ⌃C stops"), "{s}");
    assert!(s.contains("Victor Wembanyama") && s.contains("41.5"), "{s}");
    let before = reads(&t);
    t.shell.event(stream, pushed(999));
    t.flush();
    assert_eq!(reads(&t), before, "nobody of theirs");
    t.host.answer("week", |_| {
        let mut w = week();
        w["days"][1]["lineup"][0]["value"] = json!(44.5);
        Ok(w)
    });
    t.shell.event(stream, pushed(1641705));
    t.flush();
    assert_eq!(reads(&t), before + 1);
    let all = t.all();
    assert!(
        all.contains("44.5") && !all.contains("41.5"),
        "in place: {all}"
    );
    // What comes while a run is out is one run after it.
    t.host.hold("week");
    for _ in 0..3 {
        t.shell.event(stream, pushed(1641705));
        t.flush();
    }
    assert_eq!(reads(&t), before + 2);
    t.host.release("week", Ok(week()));
    t.flush();
    assert_eq!(reads(&t), before + 3);
    t.keys("\u{3}");
    let all = t.all();
    assert!(all.contains("^C · stopped"), "{all}");
    assert_eq!(all.matches("Victor Wembanyama").count(), 1, "{all}");
    assert_eq!(
        t.host.calls_of("plays_stop"),
        vec![json!({ "stream": stream })]
    );
    // A pipe that leaves nothing yet is watched for what comes, and works on the whole table.
    t.host.hold("live");
    t.run("clear").run("watch \"cat . | grep zubac\"");
    let s = t.screen().join("\n");
    assert!(s.contains("● live") && s.contains("no row has that"), "{s}");
    t.keys("\u{3}");
    // What the scores don't change isn't watched, and a write never is.
    t.run("watch news")
        .run("watch drop wemby")
        .run("watch nothing")
        .run("watch");
    let all = t.all();
    for why in [
        "watch: the scores don't change news",
        "watch: the scores don't change drop",
        "watch: no command nothing",
        "watch: what?",
    ] {
        assert!(all.contains(why), "{why}\n{all}");
    }
}

#[test]
fn tab_completes_past_a_pipe_and_after_watch() {
    let mut t = term();
    t.keys("fa | gr\t");
    assert!(
        t.cursor_row().1.ends_with("❯ fa | grep"),
        "{:?}",
        t.cursor_row()
    );
    t.keys("\x15").keys("watch gam\t");
    assert!(t.cursor_row().1.ends_with("❯ watch games"));
    t.keys("\x15").keys("rm wemb\t");
    assert!(t.cursor_row().1.ends_with("❯ rm Victor Wembanyama"));
    t.keys("\x15").keys("mv Victor Wembanyama ben\t");
    assert!(t.cursor_row().1.ends_with("❯ mv Victor Wembanyama bench"));
}

#[test]
fn git_log_lists_the_moves_made() {
    let mut t = term();
    t.host.answer("terminal", |_| {
        Ok(json!({ "since": "12/9", "more": true, "espn_read": false, "entries": [
            { "id": "w812", "at": "5:12P", "by": "you", "day": null, "ok": true, "why": null, "moves": [
                { "name": "Derrick White", "nba_id": 1628401, "action": "start", "from_slot": "BE", "to_slot": "G", "why": null },
                { "name": "Josh Hart", "nba_id": null, "action": "bench", "from_slot": "G", "to_slot": "BE", "why": "no game today" }] },
            { "id": "p44", "at": "Tue 9:00A", "by": "scheduled pickup", "day": "Thu 12/24", "ok": false, "why": "drop locked",
              "moves": [{ "name": "Jeremy Sochan", "nba_id": 1631110, "action": "add", "from_slot": null, "to_slot": null, "why": null }] }
        ] }))
    });
    t.run("git log -2");
    assert_eq!(
        t.host.calls_of("terminal"),
        vec![json!({ "teamId": 7, "what": "log", "query": { "n": 2 } })]
    );
    let all = t.all();
    for row in [
        "  w812  5:12P      you               ↑ Derrick White  BE → G",
        "                                     ↓ Josh Hart      G → BE  no game today",
        "  older ones: git log -4",
        "  ESPN's own list couldn't be read",
    ] {
        assert!(all.contains(row), "{row}\n{all}");
    }
    assert!(
        all.contains("+ Jeremy Sochan") && all.contains("for Thu 12/24"),
        "{all}"
    );
    // On a narrow screen it reads as git's own: each move's head, then who went where.
    resize_to(&mut t, 50, 24);
    t.run("clear").run("git log -2");
    let all = t.all();
    for row in [
        "  w812  5:12P  you",
        "    ↑ Derrick White  BE → G",
        "    ↓ Josh Hart  G → BE  no game today",
        "  p44  Tue 9:00A  scheduled pickup · for Thu",
        "    + Jeremy Sochan",
    ] {
        assert!(all.contains(row), "{row}\n{all}");
    }
    t.run("git log many");
    assert!(t.all().contains("git: how many is \"many\"?"));
    t.host
        .answer("terminal", |_| Err(Failure::new("no history here")));
    t.run("git log");
    assert!(t.all().contains("git: no history here"));
}

#[test]
fn whereis_says_who_has_him() {
    let mut t = term();
    for (answer, says) in [
        (
            json!({ "place": "yours", "nba_team": "SAS", "holder": "Paint Beasts" }),
            "Victor Wembanyama SAS  yours",
        ),
        (
            json!({ "place": "taken", "nba_team": "SAS", "holder": "Lvl. 9 Ogres" }),
            "Victor Wembanyama SAS  Lvl. 9 Ogres",
        ),
        (
            json!({ "place": "waivers", "nba_team": "SAS", "until": "Thu 12/24" }),
            "SAS  on waivers until Thu 12/24",
        ),
        (
            json!({ "place": "free", "nba_team": "SAS" }),
            "SAS  free · add wembanyama",
        ),
    ] {
        t.host.answer("terminal", move |_| Ok(answer.clone()));
        t.run("clear").run("whereis wemby");
        let s = t.screen().join("\n");
        assert!(s.contains(says), "{says}\n{s}");
    }
    let asked = &t.host.calls_of("terminal")[0];
    assert_eq!(asked["what"], "whereis");
    assert_eq!(
        asked["query"],
        json!({ "player": 1641705, "espn_id": 5104157 })
    );
}

#[test]
fn chmod_locks_a_player_against_drops() {
    let mut t = term();
    t.host.answer("plan", |a| {
        let kind = a["op"]["kind"].clone();
        let cancels = match kind == json!("protect") {
            true => json!(["Thu's pickup of Coby White"]),
            false => json!([]),
        };
        Ok(json!({ "plan": { "id": 12, "kind": kind, "team": "Paint Beasts", "cancels": cancels,
                             "add": { "who": who("Victor Wembanyama", 1641705), "team": "SAS" } } }))
    });
    t.host.answer("send", |_| {
        Ok(json!({ "ok": true, "message": "Protected Victor Wembanyama", "ms": 40 }))
    });
    t.run("chmod -w wemby");
    let all = t.all();
    for row in [
        "  Paint Beasts · protect",
        "  Victor Wembanyama  nothing drops him",
        "  calls off Thu's pickup of Coby White",
        "  Protect him? [y/N]",
    ] {
        assert!(all.contains(row), "{row}\n{all}");
    }
    t.keys("y\r");
    assert!(t.all().contains("  ✓ done · Protected Victor Wembanyama"));
    t.run("chmod +w wemby").keys("n\r");
    assert!(t.all().contains("  Lift it? [y/N] n"));
    t.run("protect wemby --dry");
    let asked: Vec<Value> = t.host.calls_of("plan");
    let ops: Vec<&Value> = asked.iter().map(|a| &a["op"]).collect();
    assert_eq!(
        ops,
        [
            &json!({ "kind": "protect", "p": 5104157 }),
            &json!({ "kind": "unprotect", "p": 5104157 }),
            &json!({ "kind": "protect", "p": 5104157 })
        ]
    );
    t.keys("chmod \t");
    assert!(t.all().contains("nothing drops him"));
    t.keys("\x15").keys("chmod +w wemb\t");
    let line = t.cursor_row().1;
    assert!(line.ends_with("❯ chmod +w Victor Wembanyama"), "{line}");
    // It takes one mode: with it on the line, Tab offers the flags alone.
    t.keys("\x15").keys("chmod -w wemby -\t");
    let line = t.cursor_row().1;
    assert!(!line.contains("wemby -w"), "{line}");
    t.keys("\x15");
    // Without saying which way, it asks for nothing.
    t.run("chmod wemby");
    assert!(t.all().contains("chmod: -w <player> so nothing drops him"));
    assert_eq!(t.host.calls_of("plan").len(), 3);
}

#[test]
fn a_pipe_leaves_its_rows_in_the_layout_that_fits() {
    let mut t = term();
    t.host.answer("terminal", |_| Ok(matchup_answer()));
    resize_to(&mut t, 54, 24);
    // Found by the game the narrow layout leaves out, and shown with whole columns.
    t.run("matchup | grep LAL");
    let all = t.all();
    assert!(
        all.contains("  Victor Wembanyama  41.5  ◂ C     33.0  Derrick White"),
        "{all}"
    );
    // Sorted by the game, the game stays.
    t.run("clear").run("matchup | sort -r 2");
    assert!(t.all().contains("LAL"), "{}", t.all());
}

#[test]
fn help_reads_whole_on_a_narrow_screen() {
    let mut t = term();
    resize_to(&mut t, 54, 24);
    t.run("help").run("help --all");
    let all = t.all();
    for row in [
        "  matchup    the score, and a day of it spot against",
        "             spot (today, unless you name one)",
        "  help <command> says what it takes",
    ] {
        assert!(all.contains(row), "{row}\n{all}");
    }
    assert!(!all.contains('…'), "nothing is cut: {all}");
    t.run("clear").run("help chmod");
    let all = t.all();
    assert!(
        all.contains("  chmod -w | +w <player> [-f | --dry]\n    -w: nothing drops him"),
        "{all}"
    );
}

#[test]
fn a_line_put_on_the_prompt_waits_there() {
    let mut t = term();
    t.host.answer("plan", |_| {
        Ok(
            json!({ "plan": { "id": 3, "kind": "lineup", "team": "Paint Beasts", "day": "Tue 12/22", "moves": [] } }),
        )
    });
    t.keys("stats joker");
    assert!(t.shell.put("drop wemby\r", false));
    t.flush();
    assert!(
        t.cursor_row().1.ends_with("❯ drop wemby"),
        "{:?}",
        t.cursor_row()
    );
    assert!(t.host.calls_of("plan").is_empty(), "it is only typed");
    t.keys("\r");
    assert_eq!(t.cursor_row().1, "  Send to ESPN? [y/N]");
    // A line that starts with a y never answers a question.
    assert!(!t.shell.put("yes", false));
    t.flush();
    assert_eq!(t.cursor_row().1, "  Send to ESPN? [y/N]");
    assert!(t.host.calls_of("send").is_empty());
    // What was being typed gives way, and ⌃Y has it.
    t.run("n").keys("news wemby");
    assert!(t.shell.put("ls", false));
    t.keys(" \x19");
    assert!(
        t.cursor_row().1.ends_with("❯ ls news wemby"),
        "{:?}",
        t.cursor_row()
    );
}

#[test]
fn a_line_that_needs_a_team_takes_the_prompt_into_one() {
    let on_dev = |teams: Value| -> WorldIn {
        serde_json::from_value(json!({
            "teams": teams,
            "signedIn": true,
            "user": "u1",
            "page": { "label": "Developer", "path": ["dev"], "pending": false },
        }))
        .unwrap()
    };
    let both = json!([{ "id": 7, "name": "Paint Beasts" }, { "id": 9, "name": "Minomjep" }]);
    let mut t = Term::new();
    t.host.answer("week", |_| Ok(week()));
    // Put there before your teams are read, it waits for them, entered or not.
    t.shell.set_world(on_dev(Value::Null));
    assert!(t.shell.put("fa C 5", true));
    t.keys("\r");
    assert!(t.all().contains("your teams are still being read"));
    assert!(t.cursor_row().1.ends_with("/ ❯ fa C 5"));
    t.shell.set_world(on_dev(both.clone()));
    t.flush();
    assert!(
        t.cursor_row().1.ends_with("/paint-beasts ❯ fa C 5"),
        "{:?}",
        t.cursor_row()
    );
    // Dropped before they are read, it takes the prompt nowhere.
    let mut gone = Term::new();
    gone.shell.set_world(on_dev(Value::Null));
    assert!(gone.shell.put("fa C 5", true));
    gone.keys("\x03").keys("plays");
    gone.shell.set_world(on_dev(both.clone()));
    gone.flush();
    assert!(gone.cursor_row().1.ends_with("/ ❯ plays"));
    // In a team already, the prompt stays there; a line that needs none leaves it where it is.
    t.keys("\x03");
    t.run("cd /minomjep");
    assert!(t.shell.put("fa C 5", true));
    t.flush();
    assert!(t.cursor_row().1.ends_with("/minomjep ❯ fa C 5"));
    t.keys("\x03");
    t.run("cd /dev");
    assert!(t.shell.put("stats wemby", false));
    t.flush();
    assert!(t.cursor_row().1.ends_with("/dev ❯ stats wemby"));
    // No team to go into: the command says what it needs.
    t.keys("\x03");
    t.shell.set_world(on_dev(json!([])));
    assert!(t.shell.put("fa C 5", true));
    t.flush();
    assert!(t.cursor_row().1.ends_with("/dev ❯ fa C 5"));
}

#[test]
fn help_says_where_the_docs_are() {
    let mut t = term();
    t.run("help");
    let all = t.all();
    let last = "  with examples: cv.test/developer?view=cli";
    assert!(all.contains(last), "{all}");
    t.run("clear").run("help tail");
    let all = t.all();
    let page = "  examples: cv.test/developer?view=cli&c=tail";
    assert!(all.contains(page), "{all}");
    // A name that is only a filter has the page on pipes.
    t.run("help grep");
    let all = t.all();
    let page = "  examples: cv.test/developer?view=cli&g=pipes";
    assert!(all.contains(page), "{all}");
    let links = t.host.out.borrow();
    assert!(links.contains("https://cv.test/developer?view=cli&g=pipes"));
}

#[test]
fn the_docs_get_every_command() {
    let docs = super::reference();
    let commands = docs["commands"].as_array().unwrap();
    let named = |name: &str| {
        let found = commands.iter().find(|c| c["name"] == name);
        found.unwrap_or_else(|| panic!("no {name}")).clone()
    };
    let everywhere = super::cmds::commands("cli");
    assert_eq!(commands.len(), everywhere.len());
    for (name, _, about) in everywhere {
        assert_eq!(named(name)["about"], about);
    }
    // What it only stands for, and what asks before it sends.
    for (name, stands, writes) in [
        ("fa", json!([]), false),
        ("add", json!([]), true),
        ("mv", json!([]), true),
        ("rm", json!(["drop"]), true),
        ("chmod", json!(["protect", "unprotect"]), true),
        ("top", json!(["matchup"]), false),
        ("git", json!(["today"]), false),
        ("login", json!([]), false),
    ] {
        assert_eq!(named(name)["stands"], stands, "{name}");
        assert_eq!(named(name)["writes"], writes, "{name}");
    }
    assert_eq!(named("fa")["flags"][0][0], "--pos");
    assert_eq!(named("tail")["flags"][0][0], "--scoring");
    assert_eq!(named("add")["flags"][0][0], "--dry");
    assert_eq!(docs["filters"].as_array().unwrap().len(), 5);
    assert_eq!(docs["plays"][1]["words"][0], "threes");
}

/// A pane whose writes plan a drop, and send it.
fn dropping() -> Term {
    let t = term();
    t.host.answer("plan", |_| {
        Ok(json!({ "plan": { "id": 3, "kind": "drop", "team": "Paint Beasts" } }))
    });
    t.host
        .answer("send", |_| Ok(json!({ "ok": true, "message": "gone" })));
    t
}

#[test]
fn a_line_runs_each_command_where_the_last_one_led() {
    let mut t = term();
    // `lineup` is a command only in a team's folder, and `cd` leads there.
    t.run("cd ~")
        .run("cd paint-beasts && lineup && cd tue && pwd");
    let all = t.all();
    let at = |text: &str| all.find(text).unwrap_or_else(|| panic!("{text}: {all}"));
    assert!(
        at("❯ cd paint-beasts && lineup") < at("Victor Wembanyama"),
        "{all}"
    );
    assert!(
        at("Victor Wembanyama") < at("\n/paint-beasts/week/tue\n"),
        "{all}"
    );
    assert_eq!(t.cursor_row().1, "/paint-beasts/week/tue ❯");
    assert_eq!(
        all.matches('❯').count(),
        3,
        "no prompt between two of its commands: {all}"
    );
    // It is one line of the history.
    t.keys("\x1b[A");
    assert!(t.cursor_row().1.ends_with("&& cd tue && pwd"));
    // Each has pipes of its own.
    t.keys("\x15").run("clear && help --all | wc && cd ~");
    let all = t.all();
    assert!(!all.contains("paint-beasts && lineup"), "{all}");
    assert_eq!(t.cursor_row().1, "/ ❯");
}

#[test]
fn a_line_ends_where_a_command_fails() {
    let mut t = term();
    for line in [
        "cd nowhere && pwd",
        "frobnicate && pwd",
        "fa | grep nobody && pwd",
        // What prints nothing has no row with that either.
        "cd . | grep nobody && pwd",
        "clear | grep nobody && pwd",
    ] {
        t.run("clear").run(line);
        let all = t.all();
        assert!(!all.contains("\n/paint-beasts\n"), "{line}: {all}");
        assert_eq!(t.cursor_row().1, "/paint-beasts ❯", "{line}");
    }
    assert!(!t.all().contains("command not found"), "{}", t.all());
    // What is wrong with how it is written is said before any of it runs.
    for (line, why) in [
        ("cd tue &&", "nothing after the &&"),
        ("&& cd tue", "nothing before the &&"),
        ("cd tue && fa | awk", "awk isn't one"),
        ("cd tue && | wc", "nothing before the |"),
    ] {
        t.run("clear").run(line);
        assert!(t.all().contains(why), "{line}: {}", t.all());
        assert_eq!(t.cursor_row().1, "/paint-beasts ❯", "{line}");
    }
    t.run("clear").run("cd . | wc && pwd");
    assert!(t.all().contains("0\n/paint-beasts\n"), "{}", t.all());
    t.run("watch \"games && who\"");
    assert!(t.all().contains("one command at a time"), "{}", t.all());
    // In quotes it is the question's own.
    t.host.answer("dime_new", |_| Ok(json!({ "id": 44 })));
    t.run("dime \"ls && pwd\"");
    let asked = &t.host.calls_of("dime_turn")[0];
    assert_eq!(asked["question"], json!("ls && pwd"));
}

#[test]
fn a_write_not_sent_ends_the_line() {
    let mut t = dropping();
    t.run("drop maxey && cd tue");
    assert_eq!(t.cursor_row().1, "  Send to ESPN? [y/N]");
    t.run("n");
    assert!(t.host.calls_of("send").is_empty());
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯", "no is no to the rest");
    // Nor does one that ESPN refused go on, whatever was to follow it.
    t.host
        .answer("send", |_| Ok(json!({ "ok": false, "message": "locked" })));
    t.run("drop maxey -y && drop wembanyama -y");
    assert!(t.all().contains("✗ not made"), "{}", t.all());
    assert_eq!(t.host.calls_of("send").len(), 1);

    // Each write asks for itself.
    let mut t = dropping();
    t.run("drop maxey && drop wembanyama").run("y");
    assert_eq!(t.host.calls_of("send").len(), 1);
    assert_eq!(t.cursor_row().1, "  Send to ESPN? [y/N]");
    t.run("y");
    assert_eq!(t.host.calls_of("send").len(), 2);
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯");
}

#[test]
fn ctrl_c_ends_the_whole_line() {
    // While a command reads, at a question, and in a view.
    let mut t = dropping();
    t.host.hold("search");
    t.run("stats nobody here && cd tue").keys("\x03");
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯");
    t.run("drop maxey && cd tue").keys("\x03");
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯");
    t.host.answer("stats", |_| {
        Ok(json!({ "id": 1641705, "name": "Victor Wembanyama", "team": "SAS", "games_played": 0 }))
    });
    t.run("view wembanyama && cd tue").keys("\x03");
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯");
    t.run("view wembanyama && cd tue").keys("q");
    assert_eq!(t.cursor_row().1, "/paint-beasts/week/tue ❯");

    // A send that is out can't be stopped, but the one after it isn't made.
    let mut t = dropping();
    t.host.hold("send");
    t.run("drop maxey -y && drop wembanyama -y").keys("\x03");
    t.host
        .release("send", Ok(json!({ "ok": true, "message": "gone" })));
    t.flush();
    let all = t.all();
    assert!(all.contains("✓ sent · gone"), "{all}");
    assert!(all.contains("\n^C\n"), "{all}");
    assert_eq!(t.host.calls_of("send").len(), 1);
    assert_eq!(t.cursor_row().1, "/paint-beasts ❯");
    // Alone it was only late: there was nothing left to stop.
    let mut t = dropping();
    t.host.hold("send");
    t.run("drop maxey -y").keys("\x03");
    t.host
        .release("send", Ok(json!({ "ok": true, "message": "gone" })));
    t.flush();
    assert!(!t.all().contains("^C"), "{}", t.all());
}

#[test]
fn a_line_can_close_the_shell() {
    let mut t = cv(Init::default());
    t.run("cv cd tue && cv exit && cd ~");
    assert_eq!(
        t.host.calls_of("exit"),
        vec![json!({ "code": 0, "then": null })]
    );
    assert_eq!(
        t.shell.core.st.borrow().cwd.as_ref().unwrap(),
        &["paint-beasts", "week", "tue"]
    );
}

#[test]
fn cvs_own_commands_take_pipes_and_ands() {
    let mut t = cv(Init::default());
    t.host.answer("whoami", |_| {
        Ok(json!({ "email": "wemby@example.com", "name": "laptop" }))
    });
    t.run("whoami | grep nobody && pwd");
    let all = t.all();
    assert!(all.contains("no row has that"), "{all}");
    assert!(!all.contains("\n/paint-beasts\n"), "{all}");
    t.run("clear").run("whoami | grep wemby && pwd");
    let all = t.all();
    assert!(all.contains("wemby@example.com"), "{all}");
    assert!(all.contains("\n/paint-beasts\n"), "{all}");
    // Tab follows a `cd` typed with its `cv`.
    t.run("cd ~").keys("cv cd paint-beasts && lineu\t");
    assert!(t.cursor_row().1.ends_with("&& lineup"), "{:?}", t.screen());
}

#[test]
fn a_line_from_your_own_shell_is_one_command() {
    // Its `&&`s were your shell's: one that got here is in a word, whichever quotes are in there too.
    let mut t = cv(Init {
        once: true,
        ..Init::default()
    });
    t.host.answer("dime_new", |_| Ok(json!({ "id": 44 })));
    let asked = "a'\"&&pwd";
    t.shell
        .run(&super::unix::line_of(&["dime".into(), asked.into()]));
    t.flush();
    assert_eq!(
        t.host.calls_of("dime_turn")[0]["question"],
        json!(asked),
        "{}",
        t.all()
    );
}

#[test]
fn a_command_that_is_over_fails_nothing_after_it() {
    let t = term();
    let core = &t.shell.core;
    let (old, _) = core.begin();
    let (new, _) = core.begin();
    old.fail();
    old.missing("frobnicate");
    assert_eq!(new.st(|s| s.code), 0);
    new.fail();
    assert_eq!(new.st(|s| s.code), 1);
}

#[test]
fn tab_completes_past_an_and() {
    let mut t = term();
    let typed = |t: &mut Term, keys: &str| {
        t.keys("\x15").keys(keys).keys("\t");
        t.cursor_row().1.split_once("❯ ").unwrap().1.to_string()
    };
    assert_eq!(typed(&mut t, "ls && matc"), "ls && matchup");
    assert_eq!(
        typed(&mut t, "ls && fa | gr"),
        "ls && fa | grep",
        "a pipe of the second"
    );
    assert_eq!(
        typed(&mut t, "ls && stats vic"),
        "ls && stats Victor Wembanyama"
    );
    // It completes where the `cd` before it leads: the files there, and the players of that team.
    t.keys("\x15").run("cd ~");
    assert_eq!(typed(&mut t, "lineu"), "lineu");
    assert_eq!(
        typed(&mut t, "cd paint-beasts && lineu"),
        "cd paint-beasts && lineup"
    );
    assert_eq!(
        typed(&mut t, "cd paint-beasts && cd wee"),
        "cd paint-beasts && cd week/"
    );
    t.keys("\x15").run("cd paint-beasts");
    assert_eq!(typed(&mut t, "drop vic"), "drop Victor Wembanyama");
    assert_eq!(
        typed(&mut t, "cd ../minomjep && drop vic"),
        "cd ../minomjep && drop vic",
        "he is on the team here, not there"
    );
    assert_eq!(
        typed(&mut t, "cd ../minomjep && cd - && drop vic"),
        "cd ../minomjep && cd - && drop Victor Wembanyama"
    );
    // The gray guess: a line of the history that leads somewhere from here.
    t.keys("\x15").run("cd ~ && cd paint-beasts && pwd");
    t.keys("cd ~");
    assert!(t
        .cursor_row()
        .1
        .ends_with("❯ cd ~ && cd paint-beasts && pwd"));
}
