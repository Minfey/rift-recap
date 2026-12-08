# Rift Recap: squad playtime

A self-hosted Discord bot that tracks how much time your friends spend playing League of Legends.

Everyone registers their own accounts with `/register`. The bot watches those accounts through the official Riot API and records every game they finish, in every queue. On Sunday evening it posts a summary with how many hours each person played that week, compared with the week before. Anyone can ask for the current numbers with `/playtime`.

It also keeps everything the original [Rift Recap](https://github.com/Th1nhNg0/rift-recap) does for ranked: a scoreboard image after each ranked game, LP changes, rank reports, streaks and nemeses.

One Rust binary, one SQLite file, about 20 MB of RAM. No website and no third-party service.

## The weekly summary

This is what the Sunday post looks like in Discord. Names are mentions, so they show each member's server name, and nobody gets pinged.

```text
⏱️ Weekly League time · 01 Dec 2026 – 07 Dec 2026

5h 49m in game across 10 games · ▲ 3h 49m vs last week
That's 0.7 eight-hour workdays.

🥇 @Alex — 4h 53m · 9 games · 78% W · ▲ 4h 23m
   ↳ Ranked 3h 45m · ARAM 43m · Arena 25m · Jinx ×7
🥈 @Sam — 56m · 2 games · 50% W · ▼ 34m
   ↳ Ranked 38m · ARAM 18m · Lee Sin ×1

😇 Didn't play: @Kim

Honours
🏆 Most time · @Alex — 4h 53m
🦉 Night owl · @Alex — 3 games after midnight
🐢 Longest game · @Alex — 53m (Ranked)
📈 Biggest jump · @Alex — +4h 23m
🎯 Best win rate · @Alex — 78% wins (9 games)

In-game time only, not queue or champ select · Europe/Zurich
```

Past 12h 06m, the workday line turns into how many times you could have watched the extended Lord of the Rings trilogy instead.

Honours only go out when someone earns them, so a quiet week gets a short list.

| Honour | Goes to | Needs |
|---|---|---|
| Most time | The person with the most hours | Any time played |
| Touched the most grass | The person with the fewest hours who still played | At least 3 people played |
| Night owl | Most games started between midnight and 5am | 2 or more |
| Marathon day | The biggest single day | 3 hours or more |
| Longest game | The longest single game | 35 minutes or more |
| Biggest jump | The largest increase over last week | 1 hour or more |
| Best win rate | The highest win rate | 5 games or more |

## Commands

### For everyone

| Command | What it does |
|---|---|
| `/register riot_id` | Link one of your accounts, written as `Name#Tag`. You can link up to five. The reply is private. |
| `/unregister riot_id` | Unlink one of your accounts. Autocomplete offers your own, or every account for an Administrator. |
| `/accounts [member]` | List the accounts linked to you, or to another member. Private reply. |
| `/playtime [member] [days]` | Time in game over the last 7 days, or 1 to 90 days. Leave `member` empty for the whole squad. |
| `/lastgame` | The latest ranked scoreboard, with AI commentary if it is turned on. |
| `/rank` | Everyone's current Solo/Duo and Flex rank. |
| `/players` | Every tracked account and who owns it. Private reply. |
| `/nemesis [player]` | The three enemy champions each player loses to most, and their favourite victim. |
| `/version` | The running version. |

### For admins

`/config` is only visible to members with Manage Server. Adding or removing someone else's account needs Administrator.

| Command | What it does | Permission |
|---|---|---|
| `/config channel channel` | Set the channel for ranked scoreboards | Manage Server |
| `/config rankchannel [enabled] [channel]` | Turn scheduled posts on or off, or move them. The weekly playtime summary goes here too. | Manage Server |
| `/config rankreport period` | Post a daily, weekly or monthly rank report now | Manage Server |
| `/config addplayer riot_id [nickname] [member]` | Track an account for someone. With `member`, it counts toward that person's playtime. | Administrator |
| `/config removeplayer riot_id` | Stop tracking any account | Administrator |

If an admin added an account without picking a member, the owner can claim it later with `/register`.

## How time is counted

- **Every queue counts.** That means ranked, normal Draft, Blind, Quickplay and Swiftplay, ARAM, Arena, customs and rotating modes. TFT doesn't, because Riot serves it from a different API.
- **Time means time in game.** It is the game length Riot reports in Match-V5. Queue, champion select and the loading screen are not included, so real screen time is a bit higher.
- **People, not accounts.** All accounts one member registered add up to one person. If two of them sit in the same custom lobby, that game counts once.
- **Remakes add their few minutes** but don't count as games or affect the win rate.
- **New accounts bring their history.** When someone registers, the bot imports the account's last 14 days of games in the background, up to 100 games. The first summary already has a full week and a "vs last week" figure. The bot imports one account per minute to stay inside the rate limit.
- **Downtime is recovered.** Each minute, the bot reads the last 20 games of every account. After a restart it records whatever it missed, as long as nobody played more than 20 games in the meantime.
- **The window rolls.** The Sunday post covers the 7 days before it, so one week's post picks up where the last one stopped. `/playtime` counts back from the moment you run it.
- **Comparisons need full data.** The arrow next to someone's time only appears when the bot recorded all their accounts across the earlier period too.

## Ranked features from upstream

Ranked Solo/Duo and Flex games, plus in-house customs with six or more tracked players, still get the full treatment.

<img src="docs/images/scoreboard-en.webp" alt="Ranked scoreboard posted after a game" width="860">

- A scoreboard image after each game, with KDA, damage, gold, vision, items, runes and the LP each tracked player gained or lost.
- Daily, weekly and monthly rank report cards, with honours and an MVP of the month on the monthly one. The example config turns the daily card off with `reports.daily = false`.
- Short lines under each scoreboard for win and loss streaks, new tiers, pentakills, a first quadra kill, champion milestones and recurring nemeses.
- Optional AI commentary through any OpenAI-compatible endpoint, in a voice you write in `prompt.md`.

<img src="docs/images/report-weekly-en.webp" alt="Weekly rank report card" width="560">

The [upstream README](https://github.com/Th1nhNg0/rift-recap#readme) explains the MVP rating, every highlight and the AI commentary settings in detail.

## Setup

You need three things.

1. **A Riot API key** from <https://developer.riotgames.com> that covers Account-V1, Match-V5 and League-V4. A development key works right away but expires after 24 hours. Register a personal key for a bot that keeps running.
2. **A Discord application with a bot user.** Copy the bot token. Invite it with the `bot` and `applications.commands` scopes and permissions `52224`, which is View Channel, Send Messages, Attach Files and Embed Links:
   ```text
   https://discord.com/oauth2/authorize?client_id=YOUR_APP_ID&scope=bot+applications.commands&permissions=52224
   ```
   If the channel is private, add the bot to that channel's permissions too. The bot asks for no privileged intents.
3. **Your server ID and a channel ID.** Turn on Developer Mode in Discord, then right-click the server or channel and copy its ID.

### Build and configure

Rust 1.85 or newer and a C compiler, for the bundled SQLite.

```sh
git clone https://github.com/Minfey/rift-recap.git && cd rift-recap
cargo build --release --locked

mkdir -p bot && cd bot
cp ../target/release/rift-recap .
cp ../config.example.toml config.toml
echo '[]' > players.json
cp ../.env.example .env && chmod 600 .env
```

Put `RIOT_API_KEY` and `DISCORD_TOKEN` in `.env`. In `config.toml`, set `riot.platform` to your region, such as `euw1`, `eun1`, `na1` or `kr`. Then set `discord.guild_id`, `discord.games_channel_id` and `discord.rank_channel_id`. One channel can take both. `players.json` can stay empty, because people register themselves.

```sh
args="--config config.toml --env-file .env"
./rift-recap $args check                    # validate the config, no network
./rift-recap $args probe                    # read-only check of both keys, once one account is tracked
./rift-recap $args run --register-commands  # first start: installs the slash commands
./rift-recap $args run                      # every later start
```

Run `--register-commands` again after an update that adds commands.

### Keep it running

On macOS, a launchd agent restarts the bot after a crash or a reboot. Save this as `~/Library/LaunchAgents/com.example.rift-recap.plist`, with your own paths:

```xml
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>com.example.rift-recap</string>
  <key>ProgramArguments</key>
  <array>
    <string>/Users/you/rift-recap/bot/rift-recap</string>
    <string>--config</string><string>/Users/you/rift-recap/bot/config.toml</string>
    <string>--env-file</string><string>/Users/you/rift-recap/bot/.env</string>
    <string>run</string>
  </array>
  <key>WorkingDirectory</key><string>/Users/you/rift-recap/bot</string>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>ThrottleInterval</key><integer>30</integer>
  <key>StandardOutPath</key><string>/Users/you/rift-recap/bot/logs/bot.log</string>
  <key>StandardErrorPath</key><string>/Users/you/rift-recap/bot/logs/bot.err.log</string>
</dict>
</plist>
```

```sh
mkdir -p ~/rift-recap/bot/logs
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/com.example.rift-recap.plist
launchctl kickstart -k gui/$(id -u)/com.example.rift-recap   # restart, for example after changing .env
```

On Linux, use a systemd unit:

```ini
[Unit]
Description=Rift Recap Discord bot
After=network-online.target
Wants=network-online.target

[Service]
WorkingDirectory=/opt/rift-recap
ExecStart=/opt/rift-recap/rift-recap --config /opt/rift-recap/config.toml --env-file /opt/rift-recap/.env run
Restart=always
RestartSec=10

[Install]
WantedBy=multi-user.target
```

With Docker, put `config.toml`, `players.json` and `.env` in `./bot`. The image builds from this source. Install the commands once, stop it with Ctrl-C after "Guild tracker commands installed", then start it for good:

```sh
docker compose build
docker compose run --rm rift-recap --config /bot/config.toml --env-file /bot/.env run --register-commands
docker compose up -d
```

To update, run `git pull && cargo build --release --locked`, copy the new binary into place and restart. Pending Discord posts wait in the database, so a restart loses nothing. Upstream's release updater in `deploy/` only applies if you publish releases from your own fork.

## Configuration

Relative paths resolve against the config file's folder. Unknown keys are an error, so a typo fails at startup. [`config.example.toml`](config.example.toml) has comments for every key and is set up for English, EUW and Zurich time.

| Key | Default | Meaning |
|---|---|---|
| `language` | `vi` | `en` or `vi`, for everything the bot writes |
| `players_file` | `players.json` | Accounts to start a new database with; ignored afterwards |
| `database` | `data/tracker.db` | The SQLite file |
| `retention_days` | `730` | How long games, rank snapshots and playtime are kept |
| `riot.platform` | `vn2` | Riot platform, such as `euw1`, `eun1`, `na1` or `kr` |
| `riot.history_interval_secs` | `60` | Seconds between checks of every account's match history |
| `riot.catch_up_hours` | `3` | A ranked game older than this after downtime gets no scoreboard. Its playtime still counts. |
| `riot.history_count` | `20` | Recent games read per account per check |
| `riot.request_interval_ms` | `1250` | Minimum gap between Riot requests. 1250 fits a development or personal key. |
| `discord.guild_id` | none | The one server the bot serves |
| `discord.games_channel_id` | none | Where ranked scoreboards go |
| `discord.rank_channel_id` | `0` | Where reports and the weekly playtime summary go. `0` turns scheduled posts off. |
| `reports.enabled` | `true` | Turns every scheduled post on or off |
| `reports.daily` | `true` | The daily rank card |
| `reports.monthly` | `true` | The monthly rank card, on the last day of the month |
| `reports.playtime` | `true` | The weekly playtime summary |
| `reports.timezone` | `Asia/Ho_Chi_Minh` | Time zone for schedules, days and the night-owl hours |
| `reports.hour`, `reports.minute` | `23`, `59` | When scheduled posts go out. Weekly ones go out on Sundays. |
| `highlights.enabled` | `true` | Streak, milestone and nemesis lines under scoreboards |
| `llm.*` | off | AI commentary, see the [upstream README](https://github.com/Th1nhNg0/rift-recap#ai-commentary) |

The bot reads secrets only from the environment or the `--env-file` file. These are `RIOT_API_KEY`, `DISCORD_TOKEN` and the optional `LLM_API_KEY`.

## Command line

| Command | What it does |
|---|---|
| `check` | Validates the config and opens the database. No network. |
| `probe` | Checks the Riot key and Discord token without writing anything. |
| `run [--register-commands]` | Runs the bot. `--no-discord` tracks without posting. |
| `playtime --days 7` | Prints the playtime summary in the terminal. Read-only. |
| `render-scoreboard`, `render-report --period weekly` | Draws a scoreboard or report card to a WebP file without posting it. |
| `backfill --since 2026-01-01` | Archives older ranked games quietly, for reports and nemesis records. |
| `commentary-context` | Prints what the AI commentary model would receive for a game. |

## Data and privacy

Everything stays in one SQLite file on your machine. The bot stores:

- Each tracked account's Riot ID and PUUID, and the Discord user ID of whoever registered it.
- One playtime row per account per game, with the match ID, queue, start time, length, champion and result.
- For ranked games and in-house customs, the full match from Riot, its timeline and rank snapshots. These power the scoreboards and reports.

Old data is deleted after `retention_days`. The bot only calls the Riot API, Discord, and the public Data Dragon and Community Dragon sites for champion art. It sends nothing anywhere else unless you turn on AI commentary. That sends match statistics to the provider you configure, and players' display names only if you allow it. Riot IDs and Discord IDs never go to the model.

With ten accounts the bot makes about 20 Riot requests a minute, and requests never come closer together than `request_interval_ms`.

## Development

```sh
cargo build --locked
cargo test --locked
./target/debug/rift-recap --config bot/config.toml --env-file bot/.env playtime --days 7
```

| Path | Role |
|---|---|
| `src/playtime.rs` | Groups accounts into people, totals time per mode, honours, the weekly embed |
| `src/tracker.rs` | Match-history checks, playtime recording, the 14-day import, LP per game |
| `src/discord.rs` | Slash commands, registration, posting to Discord |
| `src/store.rs` | SQLite storage, including the `playtime` table and the outbox for pending posts |
| `src/reports.rs` | Rank reports and the Sunday schedule |
| `src/riot.rs` | Rate-limited Riot client |
| `src/i18n.rs` | Every message in English and Vietnamese; the compiler checks both exist |
| `src/scoreboard.rs`, `src/report_card.rs`, `src/render.rs` | Scoreboard and report images |

## Credits and license

This is a fork of [Th1nhNg0/rift-recap](https://github.com/Th1nhNg0/rift-recap), which built the tracker, the ranked scoreboards, the report cards and the AI commentary. The fork adds self-registration, playtime tracking across all queues and the weekly playtime summary.

The code is under the MIT License in [`LICENSE`](LICENSE). The bundled Be Vietnam Pro fonts in [`assets/fonts`](assets/fonts) use the SIL Open Font License 1.1.

Rift Recap isn't endorsed by Riot Games and doesn't reflect the views or opinions of Riot Games or anyone officially involved in producing or managing Riot Games properties. Riot Games and all associated properties are trademarks or registered trademarks of Riot Games, Inc.
