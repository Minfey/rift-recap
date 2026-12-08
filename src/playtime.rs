//! Time spent in game across every queue, per person: the accounts one Discord member registered
//! count together. A summary posts with the weekly report, and `/playtime` shows one on demand.
use crate::{App, i18n::{Lang, Msg}, model::Player, presentation::{limit, plain}, store::Store};
use anyhow::Result;
use chrono::{NaiveDate, Timelike};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use serenity::all::{CreateEmbed, CreateEmbedFooter};
use std::{collections::{BTreeMap, HashMap, HashSet}, fmt::Write};

/// How far back a newly added account's games are imported: this week and the one before it.
pub const SYNC_DAYS: i64 = 14;
/// Accounts one member can register.
pub const MAX_ACCOUNTS: usize = 5;
/// A game that starts before this local hour is a late-night game.
const NIGHT_END_HOUR: u32 = 5;
/// The extended editions of the three Lord of the Rings films (228 + 235 + 263 minutes).
const LOTR_SECS: i64 = 726 * 60;
const WORKDAY_SECS: i64 = 8 * 3600;
const WEEK_SECS: i64 = 7 * 86400;
/// Hextech teal.
const COLOUR: u32 = 0x0AC8B9;

pub fn synced_key(puuid: &str) -> String { format!("playtime-synced/{puuid}") }
/// Start of the window imported for this account, or `None` until its import has run.
pub fn synced_from(store: &Store, puuid: &str) -> Option<i64> {
    store.setting(&synced_key(puuid)).ok().flatten().and_then(|t| t.parse().ok())
}

/// One account's share of one game.
#[derive(Clone, Debug, PartialEq)]
pub struct Row { pub match_id: String, pub puuid: String, pub queue: u16, pub started_at: i64, pub duration: i64, pub champion: String, pub win: bool, pub remake: bool }

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Mode { Ranked, Normal, Aram, Arena, Custom, Other }
impl Mode {
    pub fn of(queue: u16) -> Self {
        match queue {
            420 | 440 => Self::Ranked,
            400 | 430 | 480 | 490 => Self::Normal,
            100 | 450 | 2400 => Self::Aram,
            1700 | 1710 => Self::Arena,
            0 => Self::Custom,
            _ => Self::Other,
        }
    }
    pub fn label(self, lang: Lang) -> &'static str {
        lang.t(match self {
            Self::Ranked => Msg::PtRanked, Self::Normal => Msg::PtNormal, Self::Aram => Msg::PtAram,
            Self::Arena => Msg::PtArena, Self::Custom => Msg::PtCustom, Self::Other => Msg::PtOther,
        })
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Summary {
    pub start: i64,
    /// Exclusive.
    pub end: i64,
    pub timezone: String,
    /// The scheduled weekly post, rather than an on-demand `/playtime`.
    pub weekly: bool,
    /// Distinct games (remakes excluded) with at least one counted person.
    pub games: i64,
    /// Most time first. Registered people who did not play are kept with zero time.
    pub people: Vec<Person>,
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Person {
    /// Discord member, or 0 for an account an administrator added without one.
    pub owner: u64,
    pub name: String,
    pub accounts: usize,
    pub secs: i64,
    /// Remakes add their time but do not count as games.
    pub games: i64,
    pub wins: i64,
    /// Time per mode, most first.
    pub modes: Vec<(Mode, i64)>,
    /// Most played champion and its games.
    pub champion: Option<(String, i64)>,
    /// The local day with the most time, and that time.
    pub best_day: Option<(NaiveDate, i64)>,
    pub night_games: i64,
    /// Longest single game and its mode.
    pub longest: Option<(i64, Mode)>,
    /// Time in the window of the same length just before; `None` when that window was not fully recorded.
    pub previous: Option<i64>,
}
impl Person {
    /// A Discord mention renders as the member's current server name; messages never ping (no allowed mentions).
    fn who(&self) -> String { if self.owner != 0 { format!("<@{}>", self.owner) } else { format!("**{}**", plain(&self.name)) } }
    fn win_rate(&self) -> f64 { self.wins as f64 * 100.0 / self.games.max(1) as f64 }
}

/// Summary of `[start, end)` from the recorded games of the current roster.
pub fn compute(app: &App, start: i64, end: i64, weekly: bool) -> Result<Summary> {
    let roster = app.store.players()?;
    let rows = app.store.playtime(start - (end - start), end)?;
    let timezone: Tz = app.cfg.reports.timezone.parse().unwrap_or(chrono_tz::UTC);
    Ok(summarize(&roster, &rows, |p| synced_from(&app.store, &p.puuid), start, end, timezone, weekly))
}
/// The scheduled weekly summary: the seven days before `end`, so consecutive posts leave no gap.
pub fn weekly(app: &App, end: i64) -> Result<Option<Summary>> {
    if app.store.players()?.is_empty() { return Ok(None); }
    compute(app, end - WEEK_SECS, end, true).map(Some)
}

fn person_key(p: &Player) -> String { if p.owner != 0 { format!("member/{}", p.owner) } else { format!("account/{}", p.riot_id().to_lowercase()) } }

/// `coverage` gives the earliest time from which an account's games are all recorded.
pub(crate) fn summarize(roster: &[Player], rows: &[Row], coverage: impl Fn(&Player) -> Option<i64>, start: i64, end: i64, timezone: Tz, weekly: bool) -> Summary {
    let previous_start = start - (end - start);
    let mut people: BTreeMap<String, Person> = BTreeMap::new();
    let mut person_of: HashMap<&str, String> = HashMap::new();
    let mut comparable: HashMap<String, bool> = HashMap::new();
    // An account Riot never resolved has no games; a person made only of those is left out.
    for p in roster.iter().filter(|p| !p.puuid.is_empty()) {
        let key = person_key(p);
        let person = people.entry(key.clone()).or_insert_with(|| Person { owner: p.owner, name: p.name().to_owned(), ..Default::default() });
        person.accounts += 1;
        // Extra accounts are registered as "Name (Smurf)"; the shortest name is the person's own.
        if p.name().chars().count() < person.name.chars().count() { person.name = p.name().to_owned(); }
        person_of.insert(p.puuid.as_str(), key.clone());
        // The previous window compares only when every account of the person was recorded across it.
        let recorded = coverage(p).is_some_and(|from| from <= previous_start);
        *comparable.entry(key).or_insert(true) &= recorded;
    }
    let mut counted = HashSet::new();
    let mut games = HashSet::new();
    let mut previous: HashMap<&str, i64> = HashMap::new();
    let mut modes: HashMap<&str, BTreeMap<Mode, i64>> = HashMap::new();
    let mut champions: HashMap<&str, BTreeMap<&str, i64>> = HashMap::new();
    let mut days: HashMap<&str, BTreeMap<NaiveDate, i64>> = HashMap::new();
    for row in rows {
        let Some(key) = person_of.get(row.puuid.as_str()).map(String::as_str) else { continue };
        // One person with two accounts in one lobby still spent the time once.
        if row.started_at >= end || !counted.insert((key, row.match_id.as_str())) { continue; }
        if row.started_at < start { *previous.entry(key).or_default() += row.duration; continue; }
        let Some(person) = people.get_mut(key) else { continue };
        let mode = Mode::of(row.queue);
        person.secs += row.duration;
        *modes.entry(key).or_default().entry(mode).or_default() += row.duration;
        if !row.remake {
            person.games += 1;
            person.wins += i64::from(row.win);
            games.insert(row.match_id.as_str());
            *champions.entry(key).or_default().entry(row.champion.as_str()).or_default() += 1;
        }
        let local = chrono::DateTime::from_timestamp(row.started_at, 0).unwrap_or_default().with_timezone(&timezone);
        if local.hour() < NIGHT_END_HOUR { person.night_games += 1; }
        *days.entry(key).or_default().entry(local.date_naive()).or_default() += row.duration;
        if person.longest.is_none_or(|(secs, _)| row.duration > secs) { person.longest = Some((row.duration, mode)); }
    }
    for (key, person) in &mut people {
        let key = key.as_str();
        let mut by_mode: Vec<(Mode, i64)> = modes.remove(key).unwrap_or_default().into_iter().collect();
        by_mode.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        person.modes = by_mode;
        // Ties go to the alphabetically earlier champion and the earlier day.
        person.champion = champions.remove(key).unwrap_or_default().into_iter()
            .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(a.0))).map(|(c, n)| (c.to_owned(), n));
        person.best_day = days.remove(key).unwrap_or_default().into_iter().max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0)));
        person.previous = comparable.get(key).copied().unwrap_or(false).then(|| previous.get(key).copied().unwrap_or(0));
    }
    let mut people: Vec<Person> = people.into_values().collect();
    people.sort_by(|a, b| b.secs.cmp(&a.secs).then(b.games.cmp(&a.games)).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    Summary { start, end, timezone: timezone.name().to_owned(), weekly, games: games.len() as i64, people }
}

/// "12h 05m", or "45m" under an hour.
pub fn hm(secs: i64) -> String {
    let minutes = (secs.max(0) + 30) / 60;
    if minutes >= 60 { format!("{}h {:02}m", minutes / 60, minutes % 60) } else { format!("{minutes}m") }
}
fn change(delta: i64) -> String {
    if delta.abs() < 60 { "±0m".into() } else if delta > 0 { format!("▲ {}", hm(delta)) } else { format!("▼ {}", hm(-delta)) }
}

impl Summary {
    pub fn total(&self) -> i64 { self.people.iter().map(|p| p.secs).sum() }
    /// The squad's time in the window before, when every person's was fully recorded.
    pub fn previous_total(&self) -> Option<i64> { self.people.iter().map(|p| p.previous).sum() }
    fn days(&self) -> i64 { ((self.end - self.start) as f64 / 86400.0).round() as i64 }
    /// Keep one member only.
    pub fn only(mut self, owner: u64) -> Self {
        self.people.retain(|p| p.owner == owner);
        self.games = self.people.iter().map(|p| p.games).sum();
        self
    }
    pub fn range(&self, lang: Lang) -> String {
        let timezone: Tz = self.timezone.parse().unwrap_or(chrono_tz::UTC);
        let local = |ts: i64| chrono::DateTime::from_timestamp(ts, 0).unwrap_or_default().with_timezone(&timezone);
        let format = lang.t(Msg::ReportRangeFormat);
        // The end is exclusive: show the last day the window covers.
        format!("{} – {}", local(self.start).format(format), local(self.end - 1).format(format))
    }
    pub fn title(&self, lang: Lang) -> String {
        lang.f(if self.weekly { Msg::PtTitleWeekly } else { Msg::PtTitle }, &[&self.range(lang)])
    }
    /// Leaderboard: the embed description, and the body of the text form.
    pub fn body(&self, lang: Lang) -> String {
        let total = self.total();
        if total == 0 { return lang.t(Msg::PtNobody).into(); }
        let mut out = lang.f(Msg::PtTotal, &[&hm(total), &self.games]);
        if let Some(previous) = self.previous_total() {
            let compared = if self.days() == 7 { lang.f(Msg::PtVsLastWeek, &[&change(total - previous)]) } else { lang.f(Msg::PtVsBefore, &[&change(total - previous), &self.days()]) };
            let _ = write!(out, " · {compared}");
        }
        out.push('\n');
        let _ = writeln!(out, "{}", if total >= LOTR_SECS {
            lang.f(Msg::PtLotr, &[&format!("{:.1}", total as f64 / LOTR_SECS as f64)])
        } else { lang.f(Msg::PtWorkdays, &[&format!("{:.1}", total as f64 / WORKDAY_SECS as f64)]) });
        out.push('\n');
        for (i, p) in self.people.iter().filter(|p| p.secs > 0).enumerate() {
            let place = ["🥇", "🥈", "🥉"].get(i).map_or_else(|| format!("`{}.`", i + 1), |m| (*m).to_owned());
            let _ = write!(out, "{place} {} — **{}** · {}", p.who(), hm(p.secs), lang.f(Msg::PtGames, &[&p.games, &format!("{:.0}", p.win_rate())]));
            if let Some(previous) = p.previous { let _ = write!(out, " · {}", change(p.secs - previous)); }
            out.push('\n');
            let mut detail: Vec<String> = p.modes.iter().map(|(mode, secs)| format!("{} {}", mode.label(lang), hm(*secs))).collect();
            if let Some((champion, games)) = &p.champion { detail.push(format!("{} ×{games}", plain(champion))); }
            let _ = writeln!(out, "\u{2003}↳ {}", detail.join(" · "));
        }
        let idle: Vec<String> = self.people.iter().filter(|p| p.secs == 0).map(Person::who).collect();
        if !idle.is_empty() { let _ = writeln!(out, "\n{}", lang.f(Msg::PtIdle, &[&idle.join(", ")])); }
        out
    }
    /// Fun honours, each with a threshold so a quiet week does not hand them out for nothing.
    pub fn awards(&self, lang: Lang) -> Vec<String> {
        let played: Vec<&Person> = self.people.iter().filter(|p| p.secs > 0).collect();
        let line = |title: Msg, p: &Person, value: String| format!("{} · {} — {value}", lang.t(title), p.who());
        let mut out = Vec::new();
        let Some(first) = played.first() else { return out };
        out.push(line(Msg::PtAwMost, first, hm(first.secs)));
        if played.len() >= 3 && let Some(last) = played.last() { out.push(line(Msg::PtAwGrass, last, hm(last.secs))); }
        if let Some(p) = played.iter().filter(|p| p.night_games >= 2).max_by(|a, b| a.night_games.cmp(&b.night_games).then(b.secs.cmp(&a.secs))) {
            out.push(line(Msg::PtAwNight, p, lang.f(Msg::PtFmtNight, &[&p.night_games])));
        }
        if let Some((p, (day, secs))) = played.iter().filter_map(|p| p.best_day.map(|d| (*p, d))).filter(|(_, (_, secs))| *secs >= 3 * 3600)
            .max_by(|a, b| a.1.1.cmp(&b.1.1).then(b.0.secs.cmp(&a.0.secs))) {
            out.push(line(Msg::PtAwMarathon, p, lang.f(Msg::PtFmtOn, &[&hm(secs), &day.format(lang.t(Msg::PtDayFormat))])));
        }
        if let Some((p, (secs, mode))) = played.iter().filter_map(|p| p.longest.map(|l| (*p, l))).filter(|(_, (secs, _))| *secs >= 35 * 60)
            .max_by(|a, b| a.1.0.cmp(&b.1.0).then(b.0.secs.cmp(&a.0.secs))) {
            out.push(line(Msg::PtAwLongest, p, format!("{} ({})", hm(secs), mode.label(lang))));
        }
        if let Some((p, gain)) = played.iter().filter_map(|p| p.previous.map(|prev| (*p, p.secs - prev))).filter(|(_, gain)| *gain >= 3600)
            .max_by(|a, b| a.1.cmp(&b.1).then(b.0.secs.cmp(&a.0.secs))) {
            out.push(line(Msg::PtAwJump, p, format!("+{}", hm(gain))));
        }
        if let Some(p) = played.iter().filter(|p| p.games >= 5).max_by(|a, b| a.win_rate().total_cmp(&b.win_rate()).then(a.games.cmp(&b.games))) {
            out.push(line(Msg::PtAwWinRate, p, lang.f(Msg::FmtWinRate, &[&format!("{:.0}", p.win_rate()), &p.games])));
        }
        out
    }
    pub fn embed(&self, lang: Lang) -> CreateEmbed {
        let mut embed = CreateEmbed::new().title(limit(&self.title(lang), 256)).description(limit(&self.body(lang), 4096)).colour(COLOUR)
            .footer(CreateEmbedFooter::new(lang.f(Msg::PtFooter, &[&self.timezone])));
        let awards = self.awards(lang);
        if !awards.is_empty() { embed = embed.field(lang.t(Msg::HonoursSection), limit(&awards.join("\n"), 1024), false); }
        embed
    }
    /// Plain-text form, for the command line and as a fallback.
    pub fn text(&self, lang: Lang) -> String {
        let mut out = format!("{}\n\n{}", self.title(lang), self.body(lang));
        let awards = self.awards(lang);
        if !awards.is_empty() { let _ = write!(out, "\n{}\n{}\n", lang.t(Msg::HonoursSection), awards.join("\n")); }
        let _ = write!(out, "\n{}", lang.f(Msg::PtFooter, &[&self.timezone]));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    const ZURICH: Tz = chrono_tz::Europe::Zurich;
    fn at(day: u32, hour: u32) -> i64 { ZURICH.with_ymd_and_hms(2026, 12, day, hour, 0, 0).unwrap().timestamp() }
    fn account(name: &str, owner: u64, puuid: &str) -> Player {
        Player { game_name: name.into(), tag_line: "EUW".into(), nickname: String::new(), puuid: puuid.into(), baselined: true, owner }
    }
    fn row(id: &str, puuid: &str, queue: u16, started_at: i64, minutes: i64, champion: &str, win: bool) -> Row {
        Row { match_id: id.into(), puuid: puuid.into(), queue, started_at, duration: minutes * 60, champion: champion.into(), win, remake: false }
    }

    #[test]
    fn groups_accounts_by_member_and_counts_shared_lobbies_once() {
        // Week of Mon 30 Nov – Sun 6 Dec 2026; the window before starts on 23 Nov.
        let (start, end) = (at(7, 0) - WEEK_SECS, at(7, 0));
        let roster = vec![
            account("Alex", 1, "alex-main"), Player { nickname: "Alex (Smurf)".into(), ..account("Smurfy", 1, "alex-smurf") },
            account("Sam", 2, "sam"), account("Kim", 0, "kim"), account("Bob", 3, "bob"), account("Lost", 4, ""),
        ];
        let mut rows = vec![
            row("G1", "alex-main", 450, at(1, 20), 20, "Jinx", true),
            row("G2", "alex-smurf", 420, at(2, 1), 40, "Jinx", false),
            // Both of Alex's accounts in one custom lobby: one game, counted once.
            row("G3", "alex-main", 0, at(5, 14), 30, "Ahri", true),
            row("G3", "alex-smurf", 0, at(5, 14), 30, "Lux", false),
            row("G4", "alex-main", 1700, at(5, 18), 25, "Jinx", true),
            row("G5", "sam", 420, at(3, 2), 36, "Lee Sin", true),
            row("G6", "kim", 420, at(4, 19), 30, "Lux", false),
            // The week before, and a stranger's game.
            row("P1", "sam", 420, start - 86400, 60, "Lee Sin", true),
            row("X1", "stranger", 420, at(2, 19), 99, "Teemo", true),
        ];
        rows.push(Row { remake: true, ..row("R1", "kim", 420, at(4, 21), 3, "Lux", false) });
        // Alex and Sam were recorded across both windows; Kim only from this week.
        let coverage = |p: &Player| if p.puuid == "kim" { Some(start) } else { Some(start - WEEK_SECS) };
        let summary = summarize(&roster, &rows, coverage, start, end, ZURICH, true);

        let names: Vec<&str> = summary.people.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Alex", "Sam", "Kim", "Bob"]);
        let alex = &summary.people[0];
        assert_eq!((alex.owner, alex.accounts, alex.secs, alex.games, alex.wins), (1, 2, (20 + 40 + 30 + 25) * 60, 4, 3));
        assert_eq!(alex.modes[0], (Mode::Ranked, 40 * 60));
        assert_eq!(alex.champion, Some(("Jinx".into(), 3)));
        assert_eq!((alex.night_games, alex.previous), (1, Some(0)));
        assert_eq!(alex.best_day, Some((NaiveDate::from_ymd_opt(2026, 12, 5).unwrap(), 55 * 60)));
        let sam = &summary.people[1];
        assert_eq!((sam.secs, sam.previous, sam.night_games), (36 * 60, Some(3600), 1));
        // The remake adds time but not a game; Kim's earlier week was never recorded.
        let kim = &summary.people[2];
        assert_eq!((kim.owner, kim.secs, kim.games, kim.previous), (0, 33 * 60, 1, None));
        assert_eq!(summary.people[3].secs, 0);
        assert_eq!(summary.games, 6);
        assert_eq!(summary.previous_total(), None);
        assert_eq!(summary.total(), (115 + 36 + 33) * 60);

        let text = summary.text(Lang::En);
        assert!(text.contains("🥇 <@1> — **1h 55m** · 4 games · 75% W · ▲ 1h 55m"), "{text}");
        assert!(text.contains("**Kim** — **33m**"), "{text}");
        assert!(text.contains("😇 Didn't play: <@3>\n"), "the unresolved account is left out: {text}");
        assert!(text.contains("🐢 Longest game · <@1> — 40m (Ranked)"), "{text}");
        assert!(text.contains("🏆 Most time · <@1> — 1h 55m"), "{text}");
        assert!(text.contains("🌱 Touched the most grass · **Kim** — 33m"), "{text}");
        assert!(text.contains("📈 Biggest jump · <@1> — +1h 55m"), "{text}");
        assert!(!text.contains("Night owl"), "one late game each is not an award: {text}");
        assert!(!text.contains("vs last week"), "Kim's previous week is unknown: {text}");

        let mine = summary.clone().only(2);
        assert_eq!((mine.people.len(), mine.games, mine.previous_total()), (1, 1, Some(3600)));
        assert!(mine.text(Lang::En).contains("▼ 24m vs last week"));
        // Both languages render without leftover placeholders.
        for lang in Lang::ALL { assert!(!summary.text(lang).contains("{}")); }
    }

    #[test]
    fn modes_durations_and_empty_windows() {
        assert_eq!([420, 440, 400, 430, 480, 490, 450, 2400, 1700, 0, 1810].map(Mode::of),
            [Mode::Ranked, Mode::Ranked, Mode::Normal, Mode::Normal, Mode::Normal, Mode::Normal, Mode::Aram, Mode::Aram, Mode::Arena, Mode::Custom, Mode::Other]);
        assert_eq!((hm(0), hm(59 * 60 + 29), hm(3600), hm(12 * 3600 + 5 * 60)), ("0m".into(), "59m".into(), "1h 00m".into(), "12h 05m".into()));
        let summary = summarize(&[account("Bob", 3, "bob")], &[], |_| None, 0, WEEK_SECS, ZURICH, false);
        assert_eq!(summary.text(Lang::En).lines().nth(2), Some("Nobody played in this window. Suspicious."));
        assert!(summary.awards(Lang::En).is_empty());
    }
}
