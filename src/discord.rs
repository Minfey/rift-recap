use crate::{App, highlights, i18n::{Lang, Msg}, model::{Match, Notice, Player, now}, playtime, presentation as view, render, reports, tracker};
use anyhow::{Result, bail, ensure};
use serenity::{all::*, async_trait};
use std::{fmt, sync::Arc, time::Duration};
use tokio::{sync::Semaphore, time::sleep};
use tracing::{info, warn};

pub struct Handler { pub app: Arc<App>, pub slots: Semaphore }
fn mentions() -> CreateAllowedMentions { CreateAllowedMentions::new().all_users(false).all_roles(false).everyone(false).replied_user(false) }
async fn scoreboard_image(app: &App, game: &Match) -> Option<Vec<u8>> {
    match render::image(app, game.clone(), app.cfg.language, false).await {
        Ok(image) => Some(image),
        Err(error) => { warn!(%error, "Scoreboard image unavailable; retaining text scoreboard fallback"); None }
    }
}
/// Streak, milestone and nemesis lines for a game; a failure only drops them.
fn highlight_text(app: &App, game: &Match) -> String {
    highlights::text(app, game, app.cfg.language).unwrap_or_else(|error| { warn!(%error, "Highlights unavailable"); String::new() })
}
fn safe_http<T>(value: serenity::Result<T>) -> Result<T> {
    value.map_err(|error| {
        // Discord's status and error text describe the rejection only; they never echo credentials.
        if let serenity::Error::Http(HttpError::UnsuccessfulRequest(r)) = &error {
            warn!(status = r.status_code.as_u16(), code = r.error.code, message = %r.error.message, "Discord rejected the request");
        } else {
            warn!(%error, "Discord request failed");
        }
        anyhow::anyhow!("Discord request failed; check token, permissions and connectivity")
    })
}

/// An already-localized message meant for the invoking member. Any other error is logged and
/// replaced by a generic localized message, so internal details never reach Discord.
#[derive(Debug)]
struct Denied(String);
impl fmt::Display for Denied { fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result { f.write_str(&self.0) } }
impl std::error::Error for Denied {}
fn deny(text: impl Into<String>) -> anyhow::Error { anyhow::Error::new(Denied(text.into())) }
fn reply_error(error: &anyhow::Error, lang: Lang, fallback: Msg) -> String {
    match error.downcast_ref::<Denied>() {
        Some(denied) => denied.0.clone(),
        None => { warn!(%error, "Discord interaction failed"); lang.t(fallback).into() }
    }
}

#[async_trait]
impl EventHandler for Handler {
    async fn ready(&self, _: Context, _: Ready) { info!("Discord gateway ready"); }
    async fn interaction_create(&self, ctx: Context, interaction: Interaction) {
        let lang = self.app.cfg.language;
        match interaction {
            Interaction::Command(cmd) => {
                if cmd.guild_id.map(|g| g.get()) != Some(self.app.cfg.discord.guild_id) {
                    let _ = cmd.create_response(&ctx.http, CreateInteractionResponse::Message(CreateInteractionResponseMessage::new().content(lang.t(Msg::WrongGuild)).ephemeral(true).allowed_mentions(mentions()))).await;
                    return;
                }
                let deferred = if public(&cmd.data.name) { cmd.defer(&ctx.http).await } else { cmd.defer_ephemeral(&ctx.http).await };
                if deferred.is_err() { return; }
                let Ok(_slot) = self.slots.try_acquire() else {
                    let _ = cmd.edit_response(&ctx.http, EditInteractionResponse::new().content(lang.t(Msg::Busy)).allowed_mentions(mentions())).await; return;
                };
                let builder = match self.command(&cmd, &ctx.http).await {
                    Ok(reply) => reply.builder(lang),
                    Err(error) => EditInteractionResponse::new().content(reply_error(&error, lang, Msg::CommandFailed)).allowed_mentions(mentions()),
                };
                if cmd.edit_response(&ctx.http, builder).await.is_err() { warn!("Could not complete Discord command response"); }
            }
            Interaction::Autocomplete(cmd) => {
                if cmd.guild_id.map(|g| g.get()) != Some(self.app.cfg.discord.guild_id) { return; }
                // Removing players is for administrators, and members may unregister their own accounts;
                // naming one in /nemesis is for everyone.
                let admin = cmd.member.as_ref().and_then(|m| m.permissions).is_some_and(|p| p.administrator());
                let own = cmd.data.name == "unregister" && !admin;
                let allowed = matches!(cmd.data.name.as_str(), "nemesis" | "unregister") || admin;
                let mut response = CreateAutocompleteResponse::new();
                if let (true, Some(focused)) = (allowed, cmd.data.autocomplete()) {
                    let query = focused.value.to_lowercase();
                    let players = self.app.store.players().unwrap_or_default();
                    for id in players.iter().filter(|p| !own || p.owner == cmd.user.id.get()).map(|p| p.riot_id()).filter(|id| id.to_lowercase().contains(&query)).take(25) {
                        response = response.add_string_choice(id.clone(), id);
                    }
                }
                let _ = cmd.create_response(&ctx.http, CreateInteractionResponse::Autocomplete(response)).await;
            }
            _ => (),
        }
    }
}
/// Results, ranks and playtime are meant for the group (as in the original bot); settings and accounts stay private.
fn public(command: &str) -> bool { matches!(command, "lastgame" | "rank" | "version" | "nemesis" | "playtime") }
struct Reply { text: String, file: Option<(String, Vec<u8>)>, embed: Option<CreateEmbed> }
impl Reply {
    fn text(text: impl Into<String>) -> Self { Self { text: text.into(), file: None, embed: None } }
    fn embed(embed: CreateEmbed) -> Self { Self { text: String::new(), file: None, embed: Some(embed) } }
    fn builder(self, lang: Lang) -> EditInteractionResponse {
        let mut builder = EditInteractionResponse::new().allowed_mentions(mentions());
        if let Some(embed) = self.embed { builder = builder.embed(embed); }
        else if self.text.is_empty() && self.file.is_none() {
            return builder.content(lang.t(Msg::NoData));
        }
        if self.text.encode_utf16().count() > 1900 {
            builder = builder.content(lang.t(Msg::FullAttached)).new_attachment(CreateAttachment::bytes(self.text.into_bytes(), "response.txt"));
        } else { builder = builder.content(self.text); }
        if let Some((name, data)) = self.file { builder = builder.new_attachment(CreateAttachment::bytes(data, name)); }
        builder
    }
}
impl Handler {
    async fn command(&self, cmd: &CommandInteraction, http: &Http) -> Result<Reply> {
        let lang = self.app.cfg.language;
        let opts = &cmd.data.options;
        match cmd.data.name.as_str() {
            "lastgame" => {
                let Some(game) = self.app.store.get_match(None)? else { return Ok(Reply::text(lang.t(Msg::NoGames))); };
                let image = scoreboard_image(&self.app, &game).await;
                let highlights = highlight_text(&self.app, &game);
                let text = match self.app.store.setting(&format!("commentary/{}", game.id))? {
                    Some(text) => text,
                    // Imported or never-commented games get their AI commentary on first request.
                    None if self.app.llm.is_some() && !game.remake => match ai_text(&self.app, &game, &highlights).await {
                        Ok(text) => { self.app.store.commentary_done(&game.id, Some(&text))?; text }
                        Err(error) => { warn!(%error, "Optional LLM commentary unavailable"); String::new() }
                    },
                    None => String::new(),
                };
                // Commentary is optional; the text summary only stands in when the image could not be drawn.
                let text = if text.is_empty() && image.is_none() { view::commentary(&game, lang) } else { text };
                let text = highlights::join(&text, &highlights);
                Ok(Reply { text, file: image.map(|data| (format!("scoreboard.{}", render::IMAGE_EXT), data)), embed: None })
            }
            "players" => {
                let players = self.app.store.players()?;
                let lines: Vec<String> = players.iter().enumerate().map(|(i, p)| {
                    let owner = if p.owner != 0 { format!(" · <@{}>", p.owner) } else { String::new() };
                    format!("{}. {} · {}{owner}", i + 1, view::plain(p.name()), view::plain(&p.riot_id()))
                }).collect();
                Ok(Reply::text(format!("{}\n{}", lang.f(Msg::RosterTitle, &[&players.len()]), lines.join("\n"))))
            }
            "nemesis" => {
                let wanted = str_opt(opts, "player").map(|w| w.trim().to_lowercase());
                let roster: Vec<_> = self.app.store.players()?.into_iter().filter(|p| !p.puuid.is_empty())
                    .filter(|p| wanted.as_ref().is_none_or(|w| p.riot_id().to_lowercase() == *w || p.name().to_lowercase() == *w)).collect();
                if roster.is_empty() { return Err(deny(lang.t(Msg::PlayerNotTracked))); }
                let matchups = highlights::matchups(&self.app)?;
                let mut lines = vec![lang.f(Msg::NemesisTitle, &[&NEMESIS_GAMES, &self.app.cfg.retention_days])];
                for player in roster {
                    let row = matchups.get(&player.puuid);
                    let worst: Vec<String> = row.map(|m| m.worst(NEMESIS_GAMES)).unwrap_or_default().into_iter().filter(|m| m.rate() < 50.0).take(3).map(|m| m.label()).collect();
                    let mut text = if worst.is_empty() { lang.t(Msg::NemesisNone).to_owned() } else { worst.join(" · ") };
                    if let Some(victim) = row.and_then(|m| m.victim(NEMESIS_GAMES)) { text = format!("{text} | {}", lang.f(Msg::NemesisVictim, &[&victim.label()])); }
                    lines.push(format!("**{}** — {text}", view::plain(player.name())));
                }
                Ok(Reply::text(lines.join("\n")))
            }
            "version" => Ok(Reply::text(format!("rift-recap v{}", env!("CARGO_PKG_VERSION")))),
            "register" => {
                let name = member_name(cmd, cmd.user.id);
                Ok(Reply::text(self.add_account(str_opt(opts, "riot_id").unwrap_or(""), "", cmd.user.id.get(), &name, true).await?))
            }
            "unregister" => {
                let id = str_opt(opts, "riot_id").unwrap_or("").trim().to_lowercase();
                let Some(player) = self.app.store.players()?.into_iter().find(|p| p.riot_id().to_lowercase() == id) else { return Err(deny(lang.t(Msg::PlayerNotTracked))); };
                let admin = cmd.member.as_ref().and_then(|m| m.permissions).is_some_and(|p| p.administrator());
                if player.owner != cmd.user.id.get() && !admin { return Err(deny(lang.t(Msg::RegNotYours))); }
                self.remove_account(&player)?;
                Ok(Reply::text(lang.f(Msg::RegRemoved, &[&view::plain(&player.riot_id())])))
            }
            "accounts" => {
                let target = user_opt(opts, "member").unwrap_or(cmd.user.id).get();
                let accounts: Vec<Player> = self.app.store.players()?.into_iter().filter(|p| p.owner == target).collect();
                if accounts.is_empty() { return Ok(Reply::text(lang.f(Msg::AccountsNone, &[&format!("<@{target}>")]))); }
                let mut lines = vec![lang.f(Msg::AccountsTitle, &[&format!("<@{target}>")])];
                for p in &accounts {
                    let state = if p.puuid.is_empty() { format!(" · {}", lang.t(Msg::AccountUnresolved)) } else { String::new() };
                    lines.push(format!("• {} ({}){state}", view::plain(&p.riot_id()), view::plain(p.name())));
                }
                Ok(Reply::text(lines.join("\n")))
            }
            "playtime" => {
                let days = int_opt(opts, "days").unwrap_or(7).clamp(1, 90);
                let end = now();
                let mut summary = playtime::compute(&self.app, end - days * 86400, end, false)?;
                if let Some(member) = user_opt(opts, "member") {
                    summary = summary.only(member.get());
                    if summary.people.is_empty() { return Ok(Reply::text(lang.f(Msg::AccountsNone, &[&format!("<@{member}>")]))); }
                }
                Ok(Reply::embed(summary.embed(lang)))
            }
            "rank" => {
                let mut lines = Vec::new();
                for player in self.app.store.players()? {
                    if player.puuid.is_empty() { lines.push(format!("{} · {}", view::plain(player.name()), lang.t(Msg::AccountUnresolved))); continue; }
                    let text = match self.app.riot.ranks(&player.puuid).await {
                        Ok(ranks) => {
                            for rank in &ranks { self.app.store.snapshot(&player.puuid, rank, now())?; }
                            if ranks.is_empty() { lang.t(Msg::Unranked).into() }
                            else { ranks.iter().map(|r| format!("{}: {}", lang.queue(r.queue), lang.rank(r))).collect::<Vec<_>>().join(" · ") }
                        }
                        Err(_) => lang.t(Msg::RankUnavailable).into(),
                    };
                    lines.push(format!("{} — {text}", view::plain(player.name())));
                }
                Ok(Reply::text(lines.join("\n")))
            }
            "config" => {
                let permissions = cmd.member.as_ref().and_then(|m| m.permissions).unwrap_or_else(Permissions::empty);
                if !(permissions.administrator() || permissions.manage_guild()) { return Err(deny(lang.t(Msg::ManageServerRequired))); }
                let sub = opts.first().ok_or_else(|| anyhow::anyhow!("Missing subcommand"))?;
                let CommandDataOptionValue::SubCommand(opts) = &sub.value else { bail!("Invalid subcommand"); };
                let guild = self.app.cfg.discord.guild_id;
                match sub.name.as_str() {
                    "channel" => {
                        let channel = channel_opt(opts).ok_or_else(|| anyhow::anyhow!("Channel option missing"))?;
                        validate_channel(http, guild, channel).await.map_err(|p| deny(p.message(lang)))?;
                        self.app.store.set("channel_games", &channel.to_string())?;
                        Ok(Reply::text(lang.f(Msg::ChannelSet, &[&format!("<#{channel}>")])))
                    }
                    "rankchannel" => {
                        if let Some(channel) = channel_opt(opts) {
                            validate_channel(http, guild, channel).await.map_err(|p| deny(p.message(lang)))?;
                            self.app.store.set("channel_rank", &channel.to_string())?;
                        }
                        if let Some(enabled) = opts.iter().find_map(|o| if let CommandDataOptionValue::Boolean(v) = o.value { Some(v) } else { None }) {
                            self.app.store.set("rank_enabled", if enabled { "1" } else { "0" })?;
                        }
                        let enabled = self.app.store.setting("rank_enabled")?.map(|v| v == "1").unwrap_or(self.app.cfg.reports.enabled);
                        let channel = match self.app.channel(true)? { 0 => lang.t(Msg::NotSet).to_owned(), id => format!("<#{id}>") };
                        Ok(Reply::text(lang.f(Msg::ReportStatus, &[&lang.t(if enabled { Msg::Enabled } else { Msg::Disabled }), &channel])))
                    }
                    "addplayer" => {
                        if !permissions.administrator() { return Err(deny(lang.t(Msg::AdminRequired))); }
                        let owner = user_opt(opts, "member");
                        let name = owner.map(|o| member_name(cmd, o)).unwrap_or_default();
                        Ok(Reply::text(self.add_account(str_opt(opts, "riot_id").unwrap_or(""), str_opt(opts, "nickname").unwrap_or(""), owner.map_or(0, UserId::get), &name, false).await?))
                    }
                    "removeplayer" => {
                        if !permissions.administrator() { return Err(deny(lang.t(Msg::AdminRequired))); }
                        let id = str_opt(opts, "riot_id").unwrap_or("").trim().to_lowercase();
                        let Some(player) = self.app.store.players()?.into_iter().find(|p| p.riot_id().to_lowercase() == id) else { return Err(deny(lang.t(Msg::PlayerNotTracked))); };
                        self.remove_account(&player)?;
                        Ok(Reply::text(lang.f(Msg::PlayerRemoved, &[&view::plain(&player.riot_id()), &self.app.store.players()?.len()])))
                    }
                    "rankreport" => {
                        let period = str_opt(opts, "period").and_then(reports::Period::parse).unwrap_or(reports::Period::Daily);
                        if self.app.channel(true)? == 0 { return Err(deny(lang.t(Msg::RankChannelMissing))); }
                        reports::refresh_ranks(&self.app).await?;
                        if let Some(report) = reports::build(&self.app, period)? {
                            self.app.store.queue_report(&format!("manual/{}", cmd.id.get()), &reports::notice(report, lang))?;
                            Ok(Reply::text(lang.t(Msg::ReportQueued)))
                        } else { Ok(Reply::text(lang.t(Msg::NoGamesInPeriod))) }
                    }
                    _ => bail!("Unknown configuration command"),
                }
            }
            _ => bail!("Unknown command"),
        }
    }
}
impl Handler {
    /// Track a Riot account for `owner` (0: nobody). Without a nickname, the owner's name is used,
    /// with the game name added for a second account so ranked cards can tell them apart.
    async fn add_account(&self, riot_id: &str, nickname: &str, owner: u64, owner_name: &str, limited: bool) -> Result<String> {
        let lang = self.app.cfg.language;
        let mut player = tracker::parse_player(riot_id, nickname).map_err(|_| deny(lang.t(Msg::BadRiotId)))?;
        let roster = self.app.store.players()?;
        let owned = roster.iter().filter(|p| owner != 0 && p.owner == owner).count();
        if limited && owned >= playtime::MAX_ACCOUNTS { return Err(deny(lang.f(Msg::RegLimit, &[&playtime::MAX_ACCOUNTS]))); }
        let key = player.riot_id().to_lowercase();
        if let Some(existing) = roster.iter().find(|p| p.riot_id().to_lowercase() == key) { return self.claim(existing.clone(), owner, owned); }
        if roster.len() >= 100 { return Err(deny(lang.t(Msg::RosterFull))); }
        let riot = |error: anyhow::Error| { warn!(%error, "Riot lookup for a new player failed"); deny(lang.t(Msg::RiotUnavailable)) };
        player.puuid = self.app.riot.resolve(&player).await.map_err(riot)?.ok_or_else(|| deny(lang.t(Msg::PlayerNotFound)))?;
        // The same account, tracked under an older Riot ID.
        if let Some(existing) = roster.iter().find(|p| p.puuid == player.puuid) { return self.claim(existing.clone(), owner, owned); }
        player.owner = owner;
        let owner_name = owner_name.trim();
        if player.nickname.is_empty() && !owner_name.is_empty() {
            let name = if owned == 0 { owner_name.to_owned() } else { format!("{owner_name} ({})", player.game_name) };
            player.nickname = name.chars().take(64).collect();
        }
        // Baseline before adding, to avoid replaying pre-subscription games.
        let ids = self.app.riot.history(&player.puuid, self.app.cfg.riot.history_count).await.map_err(riot)?;
        self.app.store.add_player(&player)?;
        self.app.store.baseline(&player, &ids)?;
        // An immediate snapshot gives the first game and report a known LP baseline.
        match self.app.riot.ranks(&player.puuid).await {
            Ok(ranks) => for rank in &ranks { self.app.store.snapshot(&player.puuid, rank, now())?; },
            Err(error) => warn!(%error, "Initial rank snapshot unavailable; next refresh will retry"),
        }
        Ok(self.added(&player, owned + 1, roster.len() + 1))
    }
    /// An account an administrator added without an owner can be claimed by a member.
    fn claim(&self, mut existing: Player, owner: u64, owned: usize) -> Result<String> {
        let lang = self.app.cfg.language;
        if owner == 0 || existing.owner == owner { return Err(deny(lang.t(Msg::PlayerExists))); }
        if existing.owner != 0 { return Err(deny(lang.t(Msg::RegTaken))); }
        existing.owner = owner;
        self.app.store.update_player(&existing)?;
        Ok(self.added(&existing, owned + 1, self.app.store.players()?.len()))
    }
    fn added(&self, player: &Player, owned: usize, roster: usize) -> String {
        let lang = self.app.cfg.language;
        let id = view::plain(&player.riot_id());
        let mut text = if player.owner == 0 { lang.f(Msg::PlayerAdded, &[&id, &roster]) } else { lang.f(Msg::RegAdded, &[&id, &format!("<@{}>", player.owner), &owned]) };
        if playtime::synced_from(&self.app.store, &player.puuid).is_none() { text = format!("{text}\n{}", lang.f(Msg::RegImporting, &[&playtime::SYNC_DAYS])); }
        text
    }
    /// Stop tracking an account. Its recorded games stay; a later re-registration imports again.
    fn remove_account(&self, player: &Player) -> Result<()> {
        self.app.store.remove_player(&player.riot_id())?;
        if !player.puuid.is_empty() { self.app.store.unset(&playtime::synced_key(&player.puuid))?; }
        Ok(())
    }
}
/// The member's server nickname, else their display name, else their username.
fn member_name(cmd: &CommandInteraction, id: UserId) -> String {
    if id == cmd.user.id {
        return cmd.member.as_ref().and_then(|m| m.nick.clone()).or_else(|| cmd.user.global_name.clone()).unwrap_or_else(|| cmd.user.name.clone());
    }
    let resolved = &cmd.data.resolved;
    resolved.members.get(&id).and_then(|m| m.nick.clone())
        .or_else(|| resolved.users.get(&id).map(|u| u.global_name.clone().unwrap_or_else(|| u.name.clone())))
        .unwrap_or_default()
}
fn user_opt(opts: &[CommandDataOption], name: &str) -> Option<UserId> {
    opts.iter().find(|o| o.name == name).and_then(|o| if let CommandDataOptionValue::User(id) = o.value { Some(id) } else { None })
}
fn int_opt(opts: &[CommandDataOption], name: &str) -> Option<i64> {
    opts.iter().find(|o| o.name == name).and_then(|o| if let CommandDataOptionValue::Integer(n) = o.value { Some(n) } else { None })
}
/// Games against a champion before `/nemesis` lists it.
const NEMESIS_GAMES: i64 = 5;
fn str_opt<'a>(opts: &'a [CommandDataOption], name: &str) -> Option<&'a str> {
    opts.iter().find(|o| o.name == name).and_then(|o| if let CommandDataOptionValue::String(s) = &o.value { Some(s.as_str()) } else { None })
}
fn channel_opt(opts: &[CommandDataOption]) -> Option<u64> {
    opts.iter().find_map(|o| if let CommandDataOptionValue::Channel(c) = o.value { Some(c.get()) } else { None })
}

/// Why a channel cannot receive tracker messages. `Display` is English for logs.
pub enum ChannelProblem { Unreachable, NotText, MissingPermissions(Permissions) }
const REQUIRED: [(Permissions, Msg); 4] = [
    (Permissions::VIEW_CHANNEL, Msg::PermViewChannel), (Permissions::SEND_MESSAGES, Msg::PermSendMessages), (Permissions::ATTACH_FILES, Msg::PermAttachFiles),
    // Playtime summaries are embeds, which Discord drops without this permission.
    (Permissions::EMBED_LINKS, Msg::PermEmbedLinks),
];
impl ChannelProblem {
    fn message(&self, lang: Lang) -> String {
        match self {
            Self::Unreachable => lang.t(Msg::ChannelUnreachable).into(),
            Self::NotText => lang.t(Msg::ChannelNotText).into(),
            Self::MissingPermissions(missing) => {
                let names: Vec<&str> = REQUIRED.iter().filter(|(p, _)| missing.contains(*p)).map(|(_, m)| lang.t(*m)).collect();
                lang.f(Msg::ChannelMissingPerms, &[&names.join(", ")])
            }
        }
    }
}
impl fmt::Display for ChannelProblem {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result { f.write_str(&self.message(Lang::En)) }
}
pub async fn validate_channel(http: &Http, guild: u64, id: u64) -> Result<(), ChannelProblem> {
    let reachable = |_| ChannelProblem::Unreachable;
    let Channel::Guild(channel) = ChannelId::new(id).to_channel(http).await.map_err(reachable)? else { return Err(ChannelProblem::NotText); };
    if channel.guild_id.get() != guild || !matches!(channel.kind, ChannelType::Text | ChannelType::News) { return Err(ChannelProblem::NotText); }
    // Catch missing channel permissions now rather than as endless delivery retries.
    let me = http.get_current_user().await.map_err(reachable)?.id;
    let server = http.get_guild(GuildId::new(guild)).await.map_err(reachable)?;
    let member = server.id.member(http, me).await.map_err(reachable)?;
    let required = REQUIRED.iter().fold(Permissions::empty(), |all, (p, _)| all | *p);
    let missing = required - server.user_permissions_in(&channel, &member);
    if missing.is_empty() { Ok(()) } else { Err(ChannelProblem::MissingPermissions(missing)) }
}
pub async fn validate_channels(app: &App, http: &Http) -> Result<()> {
    for channel in [app.channel(false)?, app.channel(true)?] {
        if channel != 0 { validate_channel(http, app.cfg.discord.guild_id, channel).await.map_err(|p| anyhow::anyhow!("Configured channel unusable: {p}"))?; }
    }
    Ok(())
}

/// English is Discord's default text; other languages are added as client-locale localizations.
fn localize<T>(builder: T, msg: Msg, set: impl Fn(T, &'static str, &'static str) -> T) -> T {
    Lang::ALL.into_iter().filter(|l| *l != Lang::En).fold(builder, |b, lang| set(b, lang.discord_locale(), lang.t(msg)))
}
fn command(name: &str, msg: Msg) -> CreateCommand {
    localize(CreateCommand::new(name).description(Lang::En.t(msg)).dm_permission(false), msg, |b, locale, text| b.description_localized(locale, text))
}
fn option(kind: CommandOptionType, name: &str, msg: Msg) -> CreateCommandOption {
    localize(CreateCommandOption::new(kind, name, Lang::En.t(msg)), msg, |b, locale, text| b.description_localized(locale, text))
}
fn choice(option: CreateCommandOption, value: &str, msg: Msg) -> CreateCommandOption {
    let locales: Vec<_> = Lang::ALL.into_iter().filter(|l| *l != Lang::En).map(|l| (l.discord_locale(), l.t(msg))).collect();
    option.add_string_choice_localized(Lang::En.t(msg), value, locales)
}
pub async fn register(http: &Http, guild: u64) -> Result<()> {
    use CommandOptionType::{Boolean, Channel, Integer, String as Text, SubCommand, User as Member};
    // Registration runs before the gateway reports the application id, so look it up first.
    http.set_application_id(safe_http(http.get_current_application_info().await)?.id);
    let channel = || option(Channel, "channel", Msg::OptChannel).channel_types(vec![ChannelType::Text, ChannelType::News]);
    let riot_id = || option(Text, "riot_id", Msg::OptRiotId).required(true).max_length(90);
    let period = choice(choice(choice(option(Text, "period", Msg::OptPeriod).required(true), "daily", Msg::ChoiceDaily), "weekly", Msg::ChoiceWeekly), "monthly", Msg::ChoiceMonthly);
    let config = command("config", Msg::CmdConfig).default_member_permissions(Permissions::MANAGE_GUILD)
        .add_option(option(SubCommand, "channel", Msg::CmdChannel).add_sub_option(channel().required(true)))
        .add_option(option(SubCommand, "rankchannel", Msg::CmdRankchannel).add_sub_option(option(Boolean, "enabled", Msg::OptEnabled)).add_sub_option(channel()))
        .add_option(option(SubCommand, "addplayer", Msg::CmdAddplayer).add_sub_option(riot_id()).add_sub_option(option(Text, "nickname", Msg::OptNickname).max_length(64)).add_sub_option(option(Member, "member", Msg::OptOwner)))
        .add_option(option(SubCommand, "removeplayer", Msg::CmdRemoveplayer).add_sub_option(riot_id().set_autocomplete(true)))
        .add_option(option(SubCommand, "rankreport", Msg::CmdRankreport).add_sub_option(period));
    let nemesis = command("nemesis", Msg::CmdNemesis).add_option(option(Text, "player", Msg::OptPlayer).max_length(90).set_autocomplete(true));
    let register = command("register", Msg::CmdRegister).add_option(riot_id());
    let unregister = command("unregister", Msg::CmdUnregister).add_option(riot_id().set_autocomplete(true));
    let accounts = command("accounts", Msg::CmdAccounts).add_option(option(Member, "member", Msg::OptMember));
    let playtime = command("playtime", Msg::CmdPlaytime).add_option(option(Member, "member", Msg::OptMember))
        .add_option(option(Integer, "days", Msg::OptDays).min_int_value(1).max_int_value(90));
    for command in [command("lastgame", Msg::CmdLastgame), command("rank", Msg::CmdRank), command("players", Msg::CmdPlayers), command("version", Msg::CmdVersion), nemesis, config, register, unregister, accounts, playtime] {
        safe_http(GuildId::new(guild).create_command(http, command).await)?;
    }
    info!("Guild tracker commands installed; unrelated commands were not cleared");
    Ok(())
}

pub async fn delivery_worker(app: Arc<App>, http: Arc<Http>) -> Result<()> {
    loop {
        if let Some(delivery) = app.store.next_delivery()? {
            if let Err(error) = deliver(&app, &http, &delivery).await {
                warn!(%error, "Discord delivery failed; retained for retry");
                app.store.defer_delivery(delivery.id)?;
            }
        } else { sleep(Duration::from_secs(2)).await; }
    }
}
async fn deliver(app: &App, http: &Http, delivery: &crate::store::Delivery) -> Result<()> {
    let lang = app.cfg.language;
    match &delivery.notice {
        Notice::Result(m) => {
            let channel = app.channel(false)?; ensure!(channel != 0, "Game channel missing");
            // The result is the image; commentary joins it later. Text stands in only when the image failed.
            // Highlights ride along as the message text and stay when the commentary is added.
            let mut create = CreateMessage::new().allowed_mentions(mentions());
            let highlights = highlight_text(app, m);
            match scoreboard_image(app, m).await {
                Some(image) => {
                    create = create.add_file(CreateAttachment::bytes(image, format!("scoreboard.{}", render::IMAGE_EXT)));
                    if !highlights.is_empty() { create = create.content(highlights); }
                }
                None => create = create.content(highlights::join(&view::commentary(m, lang), &highlights)),
            }
            let message = safe_http(ChannelId::new(channel).send_message(http, create).await)?;
            app.store.ack(delivery.id, Some((&m.id, channel, message.id.get())))?;
        }
        Notice::Report { text, report } => {
            let channel = app.channel(true)?; ensure!(channel != 0, "Rank channel missing");
            // The card is rendered at delivery, like result scoreboards; text is the fallback.
            let card = match report {
                Some(report) => match crate::report_card::image(app, report.clone(), lang).await {
                    Ok(image) => Some((report.title(lang), report.range(lang), image)),
                    Err(error) => { warn!(%error, "Report card unavailable; sending text"); None }
                },
                None => None,
            };
            let builder = match card {
                Some((title, range, image)) => CreateMessage::new().content(format!("**{title}** · {range}")).add_file(CreateAttachment::bytes(image, format!("report.{}", render::IMAGE_EXT))),
                None if text.encode_utf16().count() <= 1900 => CreateMessage::new().content(text),
                None => CreateMessage::new().content(lang.t(Msg::ReportAttached)).add_file(CreateAttachment::bytes(text.as_bytes(), "report.txt")),
            };
            safe_http(ChannelId::new(channel).send_message(http, builder.allowed_mentions(mentions())).await)?;
            app.store.ack(delivery.id, None)?;
        }
        Notice::Playtime(summary) => {
            // Reports and the weekly summary share the report channel; the game channel stands in for it.
            let channel = match app.channel(true)? { 0 => app.channel(false)?, id => id };
            ensure!(channel != 0, "No channel for the playtime summary");
            // Members are shown by mention, which never pings: no mentions are allowed.
            safe_http(ChannelId::new(channel).send_message(http, CreateMessage::new().embed(summary.embed(lang)).allowed_mentions(mentions())).await)?;
            app.store.ack(delivery.id, None)?;
        }
    }
    Ok(())
}

/// The AI commentary for a game, bounded to one Discord message. `highlights` is the game's
/// highlight text: finding it scans the whole match history, so callers compute it once and reuse it.
async fn ai_text(app: &App, game: &Match, highlights: &str) -> Result<String> {
    let llm = app.llm.as_ref().ok_or_else(|| anyhow::anyhow!("LLM is not enabled"))?;
    let recent = app.store.recent_commentary(&game.id, 6)?;
    let highlights: Vec<String> = highlights.lines().map(str::to_owned).collect();
    Ok(view::limit(&llm.enhance(game, app.cfg.language, &recent, &highlights).await?, 2000))
}

pub async fn commentary_worker(app: Arc<App>, http: Arc<Http>) -> Result<()> {
    if app.llm.is_none() { std::future::pending::<()>().await; return Ok(()); }
    loop {
        if let Some(game) = app.store.next_commentary()? {
            let highlights = highlight_text(&app, &game);
            let text = ai_text(&app, &game, &highlights).await;
            if let Err(error) = &text { warn!(%error, "Optional LLM commentary unavailable"); }
            if let Ok(text) = text {
                if let Some((channel, message)) = app.store.message(&game.id)? {
                    // Only content changes; the scoreboard image stays attached.
                    let content = highlights::join(&text, &highlights);
                    if ChannelId::new(channel).edit_message(&http, MessageId::new(message), EditMessage::new().content(&content).allowed_mentions(mentions())).await.is_ok() {
                        app.store.commentary_done(&game.id, Some(&text))?;
                    } else { app.store.commentary_done(&game.id, None)?; warn!("Optional commentary edit failed; factual result retained"); }
                } else { app.store.commentary_done(&game.id, None)?; }
            } else { app.store.commentary_done(&game.id, None)?; }
        } else { sleep(Duration::from_secs(5)).await; }
    }
}

/// Explicit one-message preview; never starts a gateway or drains the outbox.
pub async fn post_preview(app: &App, token: &str, image: Vec<u8>, lang: Lang) -> Result<()> {
    let channel = app.channel(false)?;
    ensure!(channel != 0, "Configure a game channel before posting a preview");
    let http = Http::new(token);
    validate_channel(&http, app.cfg.discord.guild_id, channel).await.map_err(|p| anyhow::anyhow!("Preview channel unusable: {p}"))?;
    let message = safe_http(ChannelId::new(channel).send_message(&http, CreateMessage::new()
        .content(lang.t(Msg::PreviewPost))
        .add_file(CreateAttachment::bytes(image, format!("scoreboard.{}", render::IMAGE_EXT)))
        .allowed_mentions(mentions())).await)?;
    info!(message_id = message.id.get(), "Posted one scoreboard preview; no gateway started");
    Ok(())
}

pub async fn probe(token: &str) -> Result<()> {
    if token.is_empty() { return Ok(()); }
    // REST read only: no gateway, application-command writes or messages.
    safe_http(Http::new(token).get_current_user().await)?;
    info!("Discord credentials accepted (read-only probe)");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_command_definition_and_reply() {
        let cmd = command("version", Msg::CmdVersion);
        let value = serde_json::to_value(&cmd).unwrap();
        assert_eq!(value["name"], "version");
        assert_eq!(value["description"], "Show bot version");
        assert_eq!(value["description_localizations"]["vi"], "Xem phiên bản bot");

        let reply = Reply::text(format!("rift-recap v{}", env!("CARGO_PKG_VERSION")));
        assert_eq!(reply.text, format!("rift-recap v{}", env!("CARGO_PKG_VERSION")));
        assert!(reply.file.is_none());
    }

    #[test]
    fn command_visibility_matches_specification() {
        for name in ["lastgame", "rank", "version", "nemesis", "playtime"] { assert!(public(name), "{name} should be public"); }
        for name in ["players", "config", "register", "unregister", "accounts"] { assert!(!public(name), "{name} should be private"); }
    }
}
