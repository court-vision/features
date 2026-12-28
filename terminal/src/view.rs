//! What every full-screen view is ([`Screen`]), and the stats view: one player's season, drawn with
//! ratatui. (The game view is the shell's own, `shell/game_view.rs`.) It knows nothing about where it runs:
//! the shell gives it keys and writes its frames, in the web app's terminal pane (src/web.rs) and
//! in the `cv` command line (src/cli/run.rs).
//!
//! It names colors by the terminal's palette (cyan, green, dark gray…), never by value, so the web
//! pane's theme, or your terminal's, decides how it looks.

use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::symbols::Marker;
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Axis, Block, BorderType, Chart, Dataset, GraphType, Paragraph, Sparkline, SparklineBar, Tabs,
};
use ratatui::Frame;

use crate::data::{AvgStats, GameLog, PlayerStats, ViewInput};

pub(crate) const TEXT: Color = Color::Reset;
pub(crate) const SOFT: Color = Color::Gray;
pub(crate) const MUTED: Color = Color::DarkGray;
pub(crate) const ACCENT: Color = Color::Cyan;
pub(crate) const UP: Color = Color::Green;
pub(crate) const DOWN: Color = Color::Red;
pub(crate) const FORM: Color = Color::Yellow;

/// A key, by what it means rather than the bytes it came as (src/shell/input.rs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Left,
    Right,
    Up,
    Down,
    Tab,
    BackTab,
    Home,
    End,
    Enter,
    Esc,
    Backspace,
    /// ⌥⌫ or ⌃W: the word before the caret.
    BackWord,
    /// ⌃U: all that is typed.
    BackAll,
    Char(char),
}

/// Whether the view goes on after a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    Go,
    Quit,
}

/// A view that has the whole screen: it draws itself, and answers keys until one closes it.
pub trait Screen {
    fn key(&mut self, key: Key) -> Flow;
    fn draw(&self, f: &mut Frame);
    /// Whether it waits for something to be read: the command behind it is told after the key that
    /// asked.
    fn asks(&self) -> bool {
        false
    }
    /// Whether keys are typed into a line of it: a paste goes there too.
    fn typing(&self) -> bool {
        false
    }
}

impl Screen for StatsView {
    fn key(&mut self, key: Key) -> Flow {
        StatsView::key(self, key)
    }

    fn draw(&self, f: &mut Frame) {
        StatsView::draw(self, f)
    }
}

/// One stat the view can chart: its tab, how a game and the season read it.
struct Metric {
    label: &'static str,
    game: fn(&GameLog) -> f64,
    season: fn(&AvgStats) -> f64,
}

const METRICS: [Metric; 8] = [
    Metric {
        label: "FPTS",
        game: |g| g.fpts as f64,
        season: |a| a.avg_fpts,
    },
    Metric {
        label: "PTS",
        game: |g| g.pts as f64,
        season: |a| a.avg_points,
    },
    Metric {
        label: "REB",
        game: |g| g.reb as f64,
        season: |a| a.avg_rebounds,
    },
    Metric {
        label: "AST",
        game: |g| g.ast as f64,
        season: |a| a.avg_assists,
    },
    Metric {
        label: "STL",
        game: |g| g.stl as f64,
        season: |a| a.avg_steals,
    },
    Metric {
        label: "BLK",
        game: |g| g.blk as f64,
        season: |a| a.avg_blocks,
    },
    Metric {
        label: "3PM",
        game: |g| g.fg3m as f64,
        season: |a| a.avg_fg3m,
    },
    Metric {
        label: "MIN",
        game: |g| g.min as f64,
        season: |a| a.avg_minutes,
    },
];

/// Games averaged into the form line and the head's "last 5".
const FORM_GAMES: usize = 5;

/// The least room the view draws in; below it, it says how much it needs.
pub const MIN_COLS: u16 = 44;
pub const MIN_ROWS: u16 = 8;
/// The chart has the numbers beside it from this width; a narrower screen puts them under it.
const BESIDE_COLS: u16 = 72;

pub struct StatsView {
    stats: PlayerStats,
    pos: Option<String>,
    /// Oldest first, as the chart reads left to right.
    games: Vec<GameLog>,
    metric: usize,
    /// The game the cursor is on (an index into `games`).
    sel: usize,
    /// The bottom line's right end: what is drawing the view.
    pub credit: String,
}

impl StatsView {
    pub fn new(input: ViewInput) -> Self {
        let mut games = input.stats.game_logs.clone();
        games.sort_by(|a, b| a.date.cmp(&b.date));
        let sel = games.len().saturating_sub(1);
        Self {
            stats: input.stats,
            pos: input.pos.filter(|p| !p.is_empty()),
            games,
            metric: 0,
            sel,
            credit: String::new(),
        }
    }

    pub fn key(&mut self, key: Key) -> Flow {
        let last = self.games.len().saturating_sub(1);
        match key {
            Key::Esc | Key::Char('q') => return Flow::Quit,
            Key::Left | Key::Char('h') => self.sel = self.sel.saturating_sub(1),
            Key::Right | Key::Char('l') => self.sel = (self.sel + 1).min(last),
            Key::Home | Key::Char('g') => self.sel = 0,
            Key::End | Key::Char('G') => self.sel = last,
            Key::Tab | Key::Down | Key::Char('j') => {
                self.metric = (self.metric + 1) % METRICS.len()
            }
            Key::BackTab | Key::Up | Key::Char('k') => {
                self.metric = (self.metric + METRICS.len() - 1) % METRICS.len()
            }
            Key::Char(c @ '1'..='8') => self.metric = c as usize - '1' as usize,
            Key::Enter | Key::Backspace | Key::BackWord | Key::BackAll | Key::Char(_) => {}
        }
        Flow::Go
    }

    fn metric(&self) -> &'static Metric {
        &METRICS[self.metric]
    }

    fn values(&self, m: &Metric) -> Vec<f64> {
        self.games.iter().map(m.game).collect()
    }

    pub fn draw(&self, f: &mut Frame) {
        let area = f.area();
        if too_small(f) {
            return;
        }
        let [head, tabs, body, keys] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Fill(1),
            Constraint::Length(1),
        ])
        .areas(area);
        self.draw_head(f, head);
        self.draw_tabs(f, tabs);
        self.draw_keys(f, keys);
        if self.games.is_empty() {
            f.render_widget(
                Paragraph::new("no games stored this season")
                    .fg(SOFT)
                    .alignment(Alignment::Center),
                middle(body, 1),
            );
            return;
        }
        if body.width < BESIDE_COLS {
            // Narrow: the chart over the numbers, or with few rows the chart alone.
            let low = if body.height >= 22 {
                body.height * 3 / 5
            } else {
                0
            };
            let [chart, side] =
                Layout::vertical([Constraint::Fill(1), Constraint::Length(low)]).areas(body);
            self.draw_chart(f, chart);
            if low > 0 {
                self.draw_side(f, side);
            }
            return;
        }
        let side_w = (body.width * 2 / 5).clamp(36, 50);
        let [left, side] =
            Layout::horizontal([Constraint::Fill(1), Constraint::Length(side_w)]).areas(body);
        // The form strip needs a row per stat; a short pane keeps only the chart.
        let form_rows = (METRICS.len() as u16 + 2).min(left.height.saturating_sub(10));
        if form_rows >= 5 {
            let [chart, form] =
                Layout::vertical([Constraint::Fill(1), Constraint::Length(form_rows)]).areas(left);
            self.draw_chart(f, chart);
            self.draw_form(f, form);
        } else {
            self.draw_chart(f, left);
        }
        self.draw_side(f, side);
    }

    /// The player, and the stat on screen: his season average and how the last five compare.
    fn draw_head(&self, f: &mut Frame, area: Rect) {
        let s = &self.stats;
        let what = [
            Some(s.team.clone()).filter(|t| !t.is_empty()),
            self.pos.clone(),
            Some(format!(
                "{} games",
                s.games_played.max(self.games.len() as i64)
            )),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
        let name = vec![
            Span::raw(" "),
            Span::styled(s.name.to_uppercase(), Style::new().fg(TEXT).bold()),
        ];
        let mut with_what = name.clone();
        with_what.extend([Span::raw("  "), Span::styled(what, Style::new().fg(SOFT))]);
        let m = self.metric();
        let avg = (m.season)(&s.avg_stats);
        let vals = self.values(m);
        let avg_only = vec![
            Span::styled(format!("{} ", m.label), Style::new().fg(SOFT)),
            Span::styled(format!("{avg:.1}"), Style::new().fg(TEXT).bold()),
            Span::styled(" avg ", Style::new().fg(SOFT)),
        ];
        let mut right = avg_only[..2].to_vec();
        right.push(Span::styled(" avg", Style::new().fg(SOFT)));
        if vals.len() >= FORM_GAMES {
            let last = mean(&vals[vals.len() - FORM_GAMES..]);
            let (arrow, color) = if last >= avg {
                ("▲", UP)
            } else {
                ("▼", DOWN)
            };
            right.extend([
                Span::styled("  ·  last 5 ", Style::new().fg(SOFT)),
                Span::styled(format!("{last:.1} {arrow}"), Style::new().fg(color).bold()),
            ]);
        }
        right.push(Span::raw(" "));
        // A narrow screen gives up the form, then the team and games, then the average: the two
        // sides never draw over each other.
        let (left, right) = fit_sides(
            area.width,
            &[
                (&with_what, &right),
                (&with_what, &avg_only),
                (&name, &right),
                (&name, &avg_only),
                (&name, &[]),
            ],
        );
        f.render_widget(Line::from(left), area);
        f.render_widget(Line::from(right).alignment(Alignment::Right), area);
    }

    fn draw_tabs(&self, f: &mut Frame, area: Rect) {
        // A narrow screen gives up the numbers, then the room around the names.
        let names: usize = METRICS.iter().map(|m| m.label.len() + 1).sum::<usize>() - 1;
        let n = METRICS.len();
        let numbers = area.width as usize >= names + 4 * n;
        let pad = if area.width as usize >= names + 2 * n {
            " "
        } else {
            ""
        };
        let titles = METRICS.iter().enumerate().map(|(i, m)| {
            let mut title = vec![];
            if numbers {
                title.push(Span::styled(format!("{} ", i + 1), Style::new().fg(MUTED)));
            }
            title.push(Span::raw(m.label));
            Line::from(title)
        });
        f.render_widget(
            Tabs::new(titles)
                .select(self.metric)
                .style(Style::new().fg(SOFT))
                .highlight_style(Style::new().fg(ACCENT).bold().underlined())
                .divider(Span::styled("│", Style::new().fg(MUTED)))
                .padding(pad, pad),
            area,
        );
    }

    fn draw_keys(&self, f: &mut Frame, area: Rect) {
        let key = |k: &'static str| Span::styled(k, Style::new().fg(TEXT).bold());
        let say = |s: &'static str| Span::styled(s, Style::new().fg(MUTED));
        let mut keys = vec![
            Span::raw(" "),
            key("←→"),
            say(" game   "),
            key("⇥"),
            say(" or "),
            key("1-8"),
            say(" stat   "),
            key("home end"),
            say(" first, last   "),
            key("q"),
            say(" close"),
        ];
        let wide: usize = keys.iter().map(Span::width).sum();
        if area.width as usize <= wide {
            keys.drain(7..9);
        }
        let credit = if self.credit.is_empty() {
            vec![]
        } else {
            vec![Span::styled(
                format!("{} ", self.credit),
                Style::new().fg(MUTED),
            )]
        };
        // The credit goes first when the line is short: the keys stay readable.
        let (left, right) = fit_sides(area.width, &[(&keys, &credit), (&keys, &[])]);
        f.render_widget(Line::from(left), area);
        f.render_widget(Line::from(right).alignment(Alignment::Right), area);
    }

    /// The stat game by game, his five-game form over it, the season's average under both, and
    /// a rule through the game the cursor is on.
    fn draw_chart(&self, f: &mut Frame, area: Rect) {
        let m = self.metric();
        let vals = self.values(m);
        let n = vals.len();
        let avg = (m.season)(&self.stats.avg_stats);
        let top = nice_ceiling(vals.iter().copied().fold(avg, f64::max) * 1.08);
        // Fantasy points can go below zero (a short night of misses and turnovers).
        let low = vals.iter().copied().fold(0.0, f64::min);
        let bottom = if low < 0.0 { -nice_ceiling(-low) } else { 0.0 };
        let x_max = (n.max(2) - 1) as f64;

        let points: Vec<(f64, f64)> = vals
            .iter()
            .enumerate()
            .map(|(i, v)| (i as f64, *v))
            .collect();
        let form: Vec<(f64, f64)> = (0..n)
            .map(|i| (i as f64, mean(&vals[i.saturating_sub(FORM_GAMES - 1)..=i])))
            .collect();
        let season = [(0.0, avg), (x_max, avg)];
        let at = self.sel as f64;
        let rule = [(at, bottom), (at, top)];
        let here = [(at, vals[self.sel])];

        let datasets = vec![
            Dataset::default()
                .marker(Marker::Braille)
                .graph_type(GraphType::Line)
                .style(Style::new().fg(MUTED))
                .data(&rule),
            Dataset::default()
                .marker(Marker::Braille)
                .graph_type(GraphType::Line)
                .style(Style::new().fg(SOFT))
                .data(&season),
            Dataset::default()
                .marker(Marker::Braille)
                .graph_type(GraphType::Line)
                .style(Style::new().fg(FORM))
                .data(&form),
            Dataset::default()
                .marker(Marker::Braille)
                .graph_type(GraphType::Line)
                .style(Style::new().fg(ACCENT))
                .data(&points),
            Dataset::default()
                .marker(Marker::Dot)
                .graph_type(GraphType::Scatter)
                .style(Style::new().fg(TEXT).bold())
                .data(&here),
        ];

        let mid = n / 2;
        let x_labels = if n > 2 {
            vec![
                self.games[0].short_date(),
                self.games[mid].short_date(),
                self.games[n - 1].short_date(),
            ]
        } else {
            self.games.iter().map(GameLog::short_date).collect()
        };
        let y_labels = [bottom, (bottom + top) / 2.0, top].map(|v| format!("{v:>3.0}"));

        let legend = Line::from(vec![
            Span::styled("━ game ", Style::new().fg(ACCENT)),
            Span::styled("━ last 5 ", Style::new().fg(FORM)),
            Span::styled("━ season ", Style::new().fg(SOFT)),
        ])
        .alignment(Alignment::Right);
        let mut title = vec![
            Span::raw(" "),
            Span::styled(m.label, Style::new().fg(ACCENT).bold()),
            Span::styled(" game by game ", Style::new().fg(SOFT)),
        ];
        // A narrow chart keeps the stat's name and the legend; the words would run into it.
        if area.width < (title.iter().map(Span::width).sum::<usize>() + legend.width() + 3) as u16 {
            title[2] = Span::raw(" ");
        }
        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(Style::new().fg(MUTED))
            .title(Line::from(title))
            .title(legend);
        let chart = Chart::new(datasets)
            .block(block)
            .legend_position(None)
            .x_axis(
                Axis::default()
                    .bounds([0.0, x_max])
                    .labels(x_labels)
                    .style(Style::new().fg(MUTED)),
            )
            .y_axis(
                Axis::default()
                    .bounds([bottom, top])
                    .labels(y_labels)
                    .style(Style::new().fg(MUTED)),
            );
        f.render_widget(chart, area);
    }

    /// Every stat as a sparkline over his games, newest on the right, the cursor's game lit.
    fn draw_form(&self, f: &mut Frame, area: Rect) {
        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(Style::new().fg(MUTED))
            .title(Line::from(vec![
                Span::raw(" "),
                Span::styled("Every stat", Style::new().fg(TEXT).bold()),
                Span::styled(" · a bar a game ", Style::new().fg(SOFT)),
            ]));
        let inner = block.inner(area);
        f.render_widget(block, area);
        let rows =
            Layout::vertical(vec![Constraint::Length(1); inner.height as usize]).split(inner);
        for (i, (m, row)) in METRICS.iter().zip(rows.iter()).enumerate() {
            let on = i == self.metric;
            let [label, spark, avg] = Layout::horizontal([
                Constraint::Length(6),
                Constraint::Fill(1),
                Constraint::Length(7),
            ])
            .areas(*row);
            let label_style = if on {
                Style::new().fg(ACCENT).bold()
            } else {
                Style::new().fg(SOFT)
            };
            f.render_widget(Span::styled(format!(" {}", m.label), label_style), label);
            // The newest games that fit. Few games stretch to fill the row: a game is a bar a few
            // cells wide with a gap after it.
            let vals = self.values(m);
            let n = vals.len();
            let per = (spark.width as usize / n.max(1)).max(1);
            let from = n - (spark.width as usize / per).min(n);
            let top = vals.iter().copied().fold(0.0, f64::max);
            let bar_style = if on {
                Style::new().fg(ACCENT)
            } else {
                Style::new().fg(SOFT)
            };
            let mut bars: Vec<SparklineBar> = Vec::with_capacity(spark.width as usize);
            for (j, v) in vals.iter().enumerate().skip(from) {
                let style = if j == self.sel {
                    Style::new().fg(TEXT).bold()
                } else {
                    bar_style
                };
                let value = (v * 10.0).round().max(0.0) as u64;
                for k in 0..per {
                    if per >= 2 && k == per - 1 {
                        bars.push(SparklineBar::from(None::<u64>));
                    } else {
                        bars.push(SparklineBar::from(value).style(style));
                    }
                }
            }
            f.render_widget(
                Sparkline::default()
                    .data(bars)
                    .absent_value_symbol(" ")
                    .max(((top * 10.0).round() as u64).max(1)),
                spark,
            );
            let season = (m.season)(&self.stats.avg_stats);
            f.render_widget(
                Line::from(Span::styled(format!("{season:.1} "), label_style))
                    .alignment(Alignment::Right),
                avg,
            );
        }
    }

    /// The season's line, the cursor's game in full, then the games newest first with a bar each.
    fn draw_side(&self, f: &mut Frame, area: Rect) {
        // The boxes wrap their stats to the side's width (36 to 50 columns), so their heights
        // follow it: a narrow side gives the season and the game more rows and the log fewer.
        let inner = area.width.saturating_sub(2);
        let season_lines = self.season_lines(inner);
        let season_rows = season_lines.len() as u16 + 2;
        let game_lines = self.game_lines(inner);
        let game_rows = if area.height >= season_rows + game_lines.len() as u16 + 2 + 5 {
            game_lines.len() as u16 + 2
        } else {
            0
        };
        let [season, game, log] = Layout::vertical([
            Constraint::Length(season_rows),
            Constraint::Length(game_rows),
            Constraint::Fill(1),
        ])
        .areas(area);
        self.draw_season(f, season, season_lines);
        if game_rows > 0 {
            self.draw_game(f, game, game_lines);
        }
        self.draw_log(f, log);
    }

    fn draw_season(&self, f: &mut Frame, area: Rect, lines: Vec<Line<'static>>) {
        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(Style::new().fg(MUTED))
            .title(Line::from(vec![
                Span::raw(" "),
                Span::styled("Season", Style::new().fg(TEXT).bold()),
                Span::styled(" per game ", Style::new().fg(SOFT)),
            ]));
        f.render_widget(Paragraph::new(lines).block(block), area);
    }

    /// The season's averages as a table (a row of names over a row of numbers, five columns a
    /// stat) and its percentages, each wrapped into as few even rows as `width` allows.
    fn season_lines(&self, width: u16) -> Vec<Line<'static>> {
        let a = &self.stats.avg_stats;
        let cols = [
            ("MIN", a.avg_minutes),
            ("PTS", a.avg_points),
            ("REB", a.avg_rebounds),
            ("AST", a.avg_assists),
            ("STL", a.avg_steals),
            ("BLK", a.avg_blocks),
            ("TO", a.avg_turnovers),
            ("3PM", a.avg_fg3m),
        ];
        let mut lines = Vec::new();
        for row in cols.chunks(even_rows(cols.len(), width / 5)) {
            lines.push(Line::from_iter(row.iter().map(|(k, _)| {
                Span::styled(format!("{k:>5}"), Style::new().fg(MUTED))
            })));
            lines.push(Line::from_iter(row.iter().map(|(_, v)| {
                Span::styled(format!("{v:>5.1}"), Style::new().fg(TEXT))
            })));
        }
        let mut pct = vec![
            pct_span("FG", a.avg_fg_pct),
            pct_span("FT", a.avg_ft_pct),
            pct_span("TS", a.avg_ts_pct),
        ];
        if let Some(u) = self.stats.advanced_stats.as_ref().and_then(|x| x.usg_pct) {
            pct.push(pct_span("USG", u));
        }
        for row in pct.chunks(even_rows(pct.len(), width / PCT_W)) {
            lines.push(Line::from_iter(row.iter().flatten().cloned()));
        }
        lines
    }

    fn draw_game(&self, f: &mut Frame, area: Rect, lines: Vec<Line<'static>>) {
        let g = &self.games[self.sel];
        let score = match (g.team_score, g.opp_score) {
            (Some(a), Some(b)) => format!(" {a}-{b}"),
            _ => String::new(),
        };
        let won = match g.result() {
            "W" => Style::new().fg(UP).bold(),
            "L" => Style::new().fg(DOWN).bold(),
            _ => Style::new(),
        };
        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(Style::new().fg(ACCENT))
            .title(Line::from(vec![
                Span::raw(" "),
                Span::styled(
                    format!("{} {}", g.short_date(), g.matchup()),
                    Style::new().fg(TEXT).bold(),
                ),
                Span::raw(" "),
                Span::styled(g.result(), won),
                Span::styled(format!("{score} "), Style::new().fg(SOFT)),
            ]))
            .title(
                Line::from(vec![
                    Span::styled(format!(" {} ", g.fpts), Style::new().fg(ACCENT).bold()),
                    Span::styled("fpts ", Style::new().fg(SOFT)),
                ])
                .alignment(Alignment::Right),
            );
        f.render_widget(Paragraph::new(lines).block(block), area);
    }

    /// The cursor's game line, wrapped to `width`: each stat stays whole on one row.
    fn game_lines(&self, width: u16) -> Vec<Line<'static>> {
        let Some(g) = self.games.get(self.sel) else {
            return Vec::new();
        };
        let stat = |v: String, k: &'static str| {
            vec![
                Span::styled(v, Style::new().fg(TEXT)),
                Span::styled(format!(" {k}"), Style::new().fg(MUTED)),
            ]
        };
        let cells = vec![
            stat(g.min.to_string(), "min"),
            stat(g.pts.to_string(), "pts"),
            stat(g.reb.to_string(), "reb"),
            stat(g.ast.to_string(), "ast"),
            stat(g.stl.to_string(), "stl"),
            stat(g.blk.to_string(), "blk"),
            stat(g.tov.to_string(), "to"),
            stat(format!("{}/{}", g.fgm, g.fga), "fg"),
            stat(format!("{}/{}", g.ftm, g.fta), "ft"),
        ];
        wrap(cells, width, 2)
    }

    fn draw_log(&self, f: &mut Frame, area: Rect) {
        let m = self.metric();
        let avg = (m.season)(&self.stats.avg_stats);
        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(Style::new().fg(MUTED))
            .title(Line::from(vec![
                Span::raw(" "),
                Span::styled("Games", Style::new().fg(TEXT).bold()),
                Span::styled(format!(" · {} ", m.label), Style::new().fg(SOFT)),
            ]));
        let inner = block.inner(area);
        f.render_widget(block, area);
        if inner.height == 0 {
            return;
        }
        let vals = self.values(m);
        let top = vals.iter().copied().fold(0.0, f64::max).max(1.0);
        // Newest first; the window scrolls to keep the cursor's game in view.
        let order: Vec<usize> = (0..self.games.len()).rev().collect();
        let rows = inner.height as usize;
        let at = order.iter().position(|&i| i == self.sel).unwrap_or(0);
        let start = if at < rows { 0 } else { at + 1 - rows };
        let bar_w = inner.width.saturating_sub(20) as f64;
        let lines: Vec<Line> = order[start..(start + rows).min(order.len())]
            .iter()
            .map(|&i| {
                let g = &self.games[i];
                let v = vals[i];
                let color = if v >= avg { UP } else { DOWN };
                let on = i == self.sel;
                let (mark, when) = if on {
                    (
                        Span::styled("▸", Style::new().fg(ACCENT).bold()),
                        Style::new().fg(TEXT).bold(),
                    )
                } else {
                    (Span::raw(" "), Style::new().fg(SOFT))
                };
                Line::from(vec![
                    mark,
                    Span::styled(format!("{:<5} {:<4} ", g.short_date(), g.matchup()), when),
                    Span::styled(format!("{:>5} ", num(v)), Style::new().fg(color).bold()),
                    // Bars stay quiet; the cursor's game is lit
                    Span::styled(
                        bar(v / top * bar_w),
                        if on {
                            Style::new().fg(color)
                        } else {
                            Style::new().fg(color).add_modifier(Modifier::DIM)
                        },
                    ),
                ])
            })
            .collect();
        f.render_widget(Paragraph::new(lines), inner);
    }
}

/// Says how much room a view needs where the screen has less; whether it had to.
pub(crate) fn too_small(f: &mut Frame) -> bool {
    let area = f.area();
    if area.width >= MIN_COLS && area.height >= MIN_ROWS {
        return false;
    }
    let msg = format!(
        "needs {MIN_COLS}×{MIN_ROWS} · has {}×{} · q closes",
        area.width, area.height
    );
    f.render_widget(
        Paragraph::new(msg)
            .fg(SOFT)
            .alignment(Alignment::Center)
            .wrap(ratatui::widgets::Wrap { trim: true }),
        middle(area, 2),
    );
    true
}

/// The first pair of left and right spans that fit in `width` side by side, a column apart; the
/// last pair when none does.
pub(crate) fn fit_sides(
    width: u16,
    pairs: &[(&[Span<'static>], &[Span<'static>])],
) -> (Vec<Span<'static>>, Vec<Span<'static>>) {
    let w = |spans: &[Span]| spans.iter().map(Span::width).sum::<usize>();
    let (l, r) = pairs
        .iter()
        .find(|(l, r)| w(l) + w(r) < width as usize)
        .or(pairs.last())
        .copied()
        .unwrap_or((&[], &[]));
    (l.to_vec(), r.to_vec())
}

/// `rows` rows across the middle of `area`.
pub(crate) fn middle(area: Rect, rows: u16) -> Rect {
    let [_, mid, _] = Layout::vertical([
        Constraint::Fill(1),
        Constraint::Length(rows),
        Constraint::Fill(1),
    ])
    .areas(area);
    mid
}

/// Columns a percentage takes in the season box: `  FG 47.1%`, or ` USG 100.0%` at most.
const PCT_W: u16 = 11;

fn pct_span(k: &'static str, v: f64) -> [Span<'static>; 2] {
    [
        Span::styled(format!("{k:>4} "), Style::new().fg(MUTED)),
        Span::styled(format!("{:<6}", format!("{v:.1}%")), Style::new().fg(TEXT)),
    ]
}

/// How many of `n` items go on a row when at most `fit` do: as few rows as possible, kept even
/// (8 stats in 6 columns make two rows of 4, not 6 and 2).
fn even_rows(n: usize, fit: u16) -> usize {
    let fit = (fit as usize).max(1);
    let rows = n.div_ceil(fit);
    n.div_ceil(rows.max(1)).max(1)
}

/// Lays cells out left to right, `gap` columns apart, in as few rows as fit in `width`, with
/// the rows kept about even (no lone cell on the last row when the rows above could share).
pub(crate) fn wrap(cells: Vec<Vec<Span<'static>>>, width: u16, gap: u16) -> Vec<Line<'static>> {
    let widths: Vec<usize> = cells
        .iter()
        .map(|c| c.iter().map(Span::width).sum())
        .collect();
    // Where each row starts, filling every row as far as `w` allows.
    let breaks = |w: usize| {
        let mut starts = vec![0];
        let mut used = 0;
        for (i, &cw) in widths.iter().enumerate() {
            if i > 0 && used + gap as usize + cw > w {
                starts.push(i);
                used = cw;
            } else {
                used += if i > 0 { gap as usize } else { 0 } + cw;
            }
        }
        starts
    };
    let rows = breaks(width as usize).len();
    // The narrowest width that still needs no more rows spreads the cells most evenly.
    let w = (1..=width as usize)
        .find(|&w| breaks(w).len() == rows)
        .unwrap_or(width as usize);
    let starts = breaks(w);
    let mut lines: Vec<Line> = vec![Line::default(); starts.len()];
    for (i, cell) in cells.into_iter().enumerate() {
        let row = starts.iter().rposition(|&s| s <= i).unwrap_or(0);
        if starts[row] != i {
            lines[row].push_span(Span::raw(" ".repeat(gap as usize)));
        }
        lines[row].spans.extend(cell);
    }
    lines
}

fn mean(v: &[f64]) -> f64 {
    if v.is_empty() {
        0.0
    } else {
        v.iter().sum::<f64>() / v.len() as f64
    }
}

/// `38`, or `38.5` when the number has a fraction.
pub(crate) fn num(v: f64) -> String {
    if (v - v.round()).abs() < 0.05 {
        format!("{v:.0}")
    } else {
        format!("{v:.1}")
    }
}

/// A bar `w` cells long, in eighths.
fn bar(w: f64) -> String {
    const PARTS: [&str; 8] = ["", "▏", "▎", "▍", "▌", "▋", "▊", "▉"];
    let w = w.max(0.0);
    let full = w.floor() as usize;
    let part = ((w - w.floor()) * 8.0).round() as usize;
    let mut s = "█".repeat(full);
    if part >= 8 {
        s.push('█');
    } else {
        s.push_str(PARTS[part]);
    }
    s
}

/// The axis top: the next round number above `v`.
fn nice_ceiling(v: f64) -> f64 {
    if v <= 0.0 {
        return 1.0;
    }
    let step = if v > 50.0 {
        10.0
    } else if v > 10.0 {
        5.0
    } else {
        1.0
    };
    (v / step).ceil() * step
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn wemby() -> StatsView {
        let stats: PlayerStats =
            serde_json::from_str(include_str!("../tests/wemby.json")).expect("fixture");
        StatsView::new(ViewInput {
            stats,
            pos: Some("F-C".into()),
        })
    }

    fn screen(v: &StatsView, w: u16, h: u16) -> String {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| v.draw(f)).unwrap();
        let buf = t.backend().buffer().clone();
        (0..h)
            .map(|y| {
                (0..w)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn draws_the_season() {
        let v = wemby();
        let s = screen(&v, 140, 36);
        assert!(s.contains("VICTOR WEMBANYAMA"), "{s}");
        assert!(s.contains("SAS · F-C · 29 games"), "{s}");
        assert!(s.contains("FPTS game by game"), "{s}");
        assert!(s.contains("67.7"), "{s}");
        // The newest game is the cursor's: Dec 20 at New Orleans, 49 fantasy points.
        assert!(s.contains("12/20 @NOP W 109-96"), "{s}");
    }

    #[test]
    fn keys_move_the_cursor_and_the_stat() {
        let mut v = wemby();
        assert_eq!(v.key(Key::Left), Flow::Go);
        assert_eq!(v.sel, 27);
        v.key(Key::Home);
        assert_eq!(v.sel, 0);
        v.key(Key::Left);
        assert_eq!(v.sel, 0);
        v.key(Key::End);
        v.key(Key::Right);
        assert_eq!(v.sel, 28);
        v.key(Key::Tab);
        assert_eq!(v.metric().label, "PTS");
        v.key(Key::BackTab);
        v.key(Key::BackTab);
        assert_eq!(v.metric().label, "MIN");
        v.key(Key::Char('6'));
        assert_eq!(v.metric().label, "BLK");
        assert_eq!(v.key(Key::Char('q')), Flow::Quit);
        assert_eq!(v.key(Key::Esc), Flow::Quit);
    }

    #[test]
    fn small_and_short_screens() {
        let v = wemby();
        assert!(screen(&v, 43, 10).contains("needs 44×8"));
        for (w, h) in [(44, 8), (54, 11), (54, 46), (71, 25), (72, 9), (230, 11)] {
            let s = screen(&v, w, h);
            for k in ["VICTOR WEMBANYAMA", "FPTS", "MIN", "game", "q close"] {
                assert!(s.contains(k), "{w}×{h}: {k} missing\n{s}");
            }
            let numbers = s.contains("Season");
            assert_eq!(numbers, w >= 72 || h >= 25, "{w}×{h}\n{s}");
        }
        // A short pane keeps the chart and drops the form strip.
        let s = screen(&v, 120, 16);
        assert!(
            s.contains("game by game") && !s.contains("Every stat"),
            "{s}"
        );
        let s = screen(&v, 120, 30);
        assert!(s.contains("Every stat"), "{s}");
    }

    #[test]
    fn a_narrow_side_wraps_its_stats() {
        let v = wemby();
        // 80 columns leaves the side its narrowest (36): every stat still shows whole.
        let s = screen(&v, 80, 30);
        for k in [
            "MIN", "AST", "STL", "TO", "3PM", "FG", "USG", "min", "stl", "blk", "fg", "ft",
        ] {
            assert!(s.contains(k), "{k} missing:\n{s}");
        }
        assert_eq!(even_rows(8, 6), 4);
        assert_eq!(even_rows(8, 9), 8);
        assert_eq!(even_rows(4, 3), 2);
        assert_eq!(even_rows(3, 0), 1);
    }

    #[test]
    fn narrow_lines_never_overlap() {
        let v = wemby();
        let s = screen(&v, 60, 20);
        let lines: Vec<&str> = s.lines().collect();
        // The name stays whole; the five-game form gives way to the average.
        assert!(lines[0].starts_with(" VICTOR WEMBANYAMA"), "{s}");
        assert!(lines[0].contains("FPTS 67.7 avg"), "{s}");
        // The keys stay whole; the credit gives way.
        let keys = lines.last().unwrap();
        assert!(keys.contains("q close"), "{s}");
        let mut v = wemby();
        v.credit = "ratatui · Rust → Wasm".into();
        assert!(!screen(&v, 60, 20).lines().last().unwrap().contains("Wasm"));
        assert!(screen(&v, 120, 20).lines().last().unwrap().contains("Wasm"));
    }

    #[test]
    fn a_night_below_zero_stays_on_the_chart() {
        let mut v = wemby();
        v.games[0].fpts = -4;
        let s = screen(&v, 120, 30);
        assert!(s.contains(" -4 │"), "{s}");
    }

    #[test]
    fn no_games() {
        let v = StatsView::new(ViewInput {
            stats: PlayerStats {
                name: "Nobody".into(),
                ..Default::default()
            },
            pos: None,
        });
        assert!(screen(&v, 100, 20).contains("no games stored this season"));
    }

    #[test]
    #[ignore = "prints the view: cargo test -- --ignored --nocapture"]
    fn print() {
        let mut v = wemby();
        v.key(Key::Left);
        v.key(Key::Left);
        // CV_SIZE=80x24 picks another size.
        let size = std::env::var("CV_SIZE").unwrap_or_else(|_| "150x34".into());
        let (w, h) = size.split_once('x').expect("WxH");
        println!(
            "{}",
            screen(&v, w.parse().expect("W"), h.parse().expect("H"))
        );
    }

    #[test]
    fn helpers() {
        assert_eq!(bar(2.5), "██▌");
        assert_eq!(bar(0.0), "");
        assert_eq!(num(38.0), "38");
        assert_eq!(num(38.5), "38.5");
        assert_eq!(nice_ceiling(73.1), 80.0);
        assert_eq!(nice_ceiling(13.2), 15.0);
        assert_eq!(nice_ceiling(3.2), 4.0);
    }
}
