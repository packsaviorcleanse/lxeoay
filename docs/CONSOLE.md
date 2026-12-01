# The stream console

`evil-boom console` is a web page for whoever runs the stream (Vedal, say, or a trusted mod; Evil is the streamer): start and stop the game, choose
the level and who's playing, pause, change speed and volume, restart a level, and see and act
on what Evil is doing. The game runs as its child process, in the window the stream captures.

```sh
evil-boom console                       # serves on 0.0.0.0:7878 and prints the page's URL with its token
evil-boom console --bind 127.0.0.1:7878 # this machine only
evil-boom console --new-token           # a new token; the old one stops working
```

Open the printed URL (it carries `?t=TOKEN`). Every request needs the token, from this machine
too: otherwise any web page open in that person's browser could control the game.

## How it's put together

```
browser(s)  --HTTP, polled, token-->  evil-boom console            (the supervisor)
                                          | settings and token: config/console.local.json
                                          | starts and stops the game, keeps its output
                                          v   TCP on 127.0.0.1, JSON lines both ways
                                      evil-boom watch ... --control ADDR   (the game)
                                      DSDA-Doom, the bot, the Neuro link, the window OBS captures
```

Settings that need a new game process (the WAD, skill, seed, who directs her, the Neuro URL, the
window's size, the game's rendering size, vsync, full screen, the ultra instinct)
apply when the game is next started. Everything else (pause, speed, volume, restart the level,
another map) goes to the running game at once. A game that crashes or hangs can be restarted
automatically, at the level she was on.

## Settings

Kept in `config/console.local.json` (git-ignored; made on first start), edited from the page's
Settings section, in six groups. A change is used when the game's next started (Start saves the
form's changes first).

| on the page | in the file | |
|---|---|---|
| **Game:** WAD, Level, Skill | `wad`, `map`, `skill` | where she starts (an IWAD by short name only; skill 0 = no monsters) |
| Seed (testing) | `seed` | a fixed seed, which plays the same each time; empty: random each start |
| She can die | `mortal` | off: nothing hurts her from the start (God mode, on the Debug tab, switches it while she plays) |
| Go on through the episode | `episode` | out by an exit, on to the next level with what she has |
| Restart the game if it crashes or hangs | `auto_restart` | at the level she was on |
| **Title card:** Doom's own screens | `present` | the title card, the menu, the melt, the tally, the finales |
| At the title card | `title_wait`, `evil_starts` | go straight in through the menu; wait for Begin; or Evil chooses the game (Neuro or GPT directing), Begin still starting it |
| **Who directs her:** Directed by, Neuro URL | `mode`, `neuro_url` | `bot`, `neuro` (at `neuro_url`), `gpt` (the stand-in) |
| Your name, as she's told it | `console_name` | who she's told says or does what comes from the page ("Vedal: ...", "Vedal did doom_go ..."); Vedal by default |
| Levels, Skills, Play she may choose | `evil_maps`, `evil_skills`, `evil_play` | what Evil's offered when she chooses the game (skills 1-4: never Nightmare) |
| She goes on to the next level herself; She may restart a level | `evil_next`, `evil_restart` | hers while she directs: from the tally (else it goes on after 30 s); after 90 s with nothing new |
| Instinct off from the start | `instinct_off` | directed: she stands and waits when an action's done (`--instinct off`), her starting settings' instinct made off to match |
| **Multiplayer** (its own tab): Players, Kind of game | `players`, `multi` | 1 (Evil alone) to 4, each a bot of her own in one game (`--players`); `coop`, `deathmatch` or `altdeath` |
| ...in a window of your own | `human_window` | your view in its own window, its keyboard and mouse yours (`--human-window`); the game's main window stays the stream's (every view, or the camera) for OBS; the sound stays yours whoever's on camera |
| Your window's size, Full screen | `human_window_size`, `human_fullscreen` | that window's size as it opens ("" 960x720; it can be resized after), or the whole screen it's on at the desktop's resolution (`--human-window-size`, `--human-fullscreen`); the picture in it is drawn at the game rendering resolution |
| You play too | `human` | player 1 is whoever's at the game's window, by its keyboard and mouse (`--human`); the Neuros, if they direct, players 2 on |
| Camera | `camera` | what the window shows as the game begins: `grid` (every view) or a player's number (their view filling it, the sound theirs); switched from the Live tab as it plays |
| Each bot (a deathmatch): Hunts, Hunting, Fighting | `no_hunt`, `hunt_styles`, `fight_styles` | per player in order, comma-separated: the ones that don't go looking, and each one's styles (`--hunt`, `--hunt-style`, `--fight-style`; steady unless set) |
| Frag limit, Time limit (minutes) | `frag_limit`, `minutes` | a deathmatch over at so many frags, or after so long (20 and 10 unless set; 0: no limit) |
| **Ultra instinct:** on or off, Deaths on a level before it's hers | `ultra`, `ultra_after` | once a level has killed her that often (3 unless set; 0: from its start), a death is undone and the fight searched for her in the game itself, for up to 30 s (60 after as many deaths again), got back as she plays. On unless turned off; only where she can die |
| Seconds a death is undone, Game speed while it searches, Worker processes | `ultra_back`, `ultra_speed`, `ultra_workers` | how far back (5; 1 to 20), the game's pace meanwhile (0.5; up to 1), and the processes that search (8; 0: the game itself, the picture stopping for each look) |
| **Window:** Layout | `layout` | `stream` (16:9, the game and a viewers' column) or `watcher` (the game, the map and her log) |
| Window resolution, Vsync, Full screen | `window_size`, `vsync`, `fullscreen` | the window's size (empty: the picture's own, 1920x1080 for the stream, scaled to fit), frames at the screen's refresh, the whole screen (borderless) |
| Game rendering resolution | `render_size` | the size the game itself is drawn at (empty: 640x480; 320x200 as in 1994, stretched to 4:3 as its screens were); the stream's game is 1440x1080 of its picture |
| **Sound:** Music | `music` | the songs as recorded, from your own Steam copy of the DOOM + DOOM II re-release: `sc55` (the original soundtrack on a Roland SC-55) or `idkfa` (Andrew Hulshult's); empty: all as MIDI |
| MIDI synth | `soundfont` | for the songs not recorded: empty for the default (`soundfonts/SC-55.sf2` if it's there, else OPL), `opl`, or a SoundFont in `soundfonts/` by name |
| Start muted | `muted`, and the Sound section's `sfx_volume`, `music_volume`, `master_volume` | the game's sound |
| **Picture:** Brightness, View (FOV) | `brightness`, `fov` | how bright the game's frame is shown (0, Doom's own, to 10: a gamma curve, the dark lifted most), and how wide its view in degrees (60 to 120; Doom's own is 90). Both change as it plays and are kept for the next game. A wider view makes movement look slower; the weapon is drawn the same |
| Red flash, Gold flash, Green tint | `flash_red`, `flash_gold`, `flash_green` | how strong the game's screen flashes are shown, 0 (none) to 100 (Doom's own); 50 unless set: the red of being hurt and of the berserk pack, the gold of a pickup, the green of the radiation suit |

More than one player: each directed by her own Neuro, player 1 at the Neuro URL and each next
one at the port after (`tools/neuro/garys.sh N` starts that many Garys); in a deathmatch her
instinct is always off (docs/NEURO.md). The GPT stand-in plays only alone. Doom's own screens, the stream layout, the ultra
instinct and Evil choosing the game are left out; the window is co-op's own (each one's view,
the map, their cards). From the page: pause, speed, sound, the picture, god mode, the exits, and
Talk to Evil and her settings (to every one) work; Restart level and Go to level don't yet.

The camera: on the Live tab (Players) and the Multiplayer tab's Now, a button for every view at
once and one for each player, named as her Neuro reported herself on connecting; the window
then shows that player's view large, the standings beside it, the others small, and the game's
sound is heard as that player hears it. In the window itself 1-4 switch it, 0 every view, C the
next. In a deathmatch the Evil tab's settings are hers there (fight, hunt, risk, powerups; no
goal, no stance, no instinct: it's always off), kept for her start and sent to every one, over
each bot's own on the Multiplayer tab; and the log has each frag ("frag: player 2 fragged
player 1 (P1 0, P2 1)") and the match's end ("match over: player 2 won (...)") as events.

Settings that apply only under others are shown only then: the Neuro URL for Neuro, Evil's for
Neuro or GPT, the title card's choice with Doom's own screens, the column for the stream.

`neuro_urls` (in the same file, edited only there) lists the Neuro servers the page may choose
from: the page can never point the game at an arbitrary host. It's read when the console starts,
and the console writes the file back when settings are saved, so stop the console before
editing it (the page says so under the Neuro URL).

## The page

A top bar and five tabs. The bar is there whatever tab is open: whether the console, the game
and Neuro are up, where she is (the level, its time, her health and armor), and what's wanted
mid-stream (Pause, Restart level, Mute, Reconnect Neuro). The tabs, by what you're doing:

- **Live**, while she plays: Run (start, stop, Begin, another level), Talk to Evil, the View,
  and Evil's side (who's directing, her question with its choices, her calls, what she's told
  and what she does).
- **Evil**: her goal and settings, which of them are locked from her, and how soon she's
  pushed.
- **Setup**, before a game: Settings (saved, used when a game starts), the stream column, and
  the sound and picture as each game is given them.
- **Multiplayer**, before a game: how many play (1 to 4), co-op or a deathmatch and its limits,
  who directs each; while one plays, each player's health, kills, deaths (frags), Neuro and
  what she's doing (on the Live tab too).
- **Debug**: speed, god mode and the exits; looking and acting as her, a raw action, why; the
  log.

`?tab=setup` in the address opens a tab. Within a tab a section folds by its title and moves by
the grip at its right (Reset layout puts them back).

What's seldom changed is under an **Advanced** fold in its section, shut until you open it (the
flash strengths, the chat box and map heights, the seed, the rendering resolution, the MIDI
synth, how soon she's pushed); a fold stays as you left it. A **?** beside a heading says what
the section is: hover, or click to keep it shown. The stream column's controls show only when
the window's layout is the stream's.

What the looks mean: the violet button is the main thing to do in its place, and violet is
what's switched on; a red outline ends or restarts something (Stop, Restart level). A tick box
is a switch. A padlock by one of her settings, shut and gold, is that setting locked from her:
click it to lock or free it.

The top bar's readout is the game's own bar: the map, the level's time, her health (green,
amber from 60, red from 25) and armor. Run shows the tally (kills, items, secrets, each with
its bar, lit when all are had), her ammo and her keys. The logo and the lettering are the
stream window's, served by the console itself (`evil-boom-logo.png`, `evil-boom-font.ttf`,
`evil-boom-icon.png`: no token needed, nothing secret in them); nothing is fetched from
elsewhere.

With no game running, the Evil tab is what she starts the next game with: her goal and settings
kept there (`evil_goal`, `evil_policy` in the file) are given to a directed game once its first
level has begun, as orders of yours, and she's told so. "Forget what's kept" leaves her the
game's own. The locks and how soon she's pushed can be set there before a game too. While she
plays, the tab acts on the game as it is, and what's kept for the start isn't changed.

Evil's card. Evil's card shows her goal, her settings, an open question with
its choices and countdown, `doom_why`, the last lines told her and her last actions. It can act
for her: answer the question, set a goal, change a setting, look, ask why, take over the fight.
Actions from the page are marked as yours, and she's told of them by the name in Settings (`console_name`, Vedal by default). Below her settings, the stream's own: how
soon a decision's forced on her when she's waited with nothing to do (6 s) or left a question
unanswered (3 s), and how often at most she's asked what next while she's on with something
(15 s); 0 for never; how long a question waits for her answer before its default's taken
(8 s; 0: till she answers). Kept in `config/console.local.json` (`force_idle`, `force_ask`,
`force_next`, `answer_wait`) for the next game.

**Locks.** Tick a policy or goal setting to keep it under stream control. You can
still change the value from the page. Evil sees the unlocked fields for the current
game mode and can read the whole policy with an empty `doom_policy` call, even
when you lock every field. Locking both goal fields removes `doom_goal` from
her menu. Locking instinct sets it on in ordinary play and off in deathmatch.
The locks take effect immediately and persist for the next game in `evil_locked`.
Use `watch --lock` to set them from the command line.

The Stream column section sets the stream window's column: its side, which of its items it
shows (the logo and a box for chat at the top, the level, the map, now, Evil's calls, a question she's been asked with
its choices and clock, Evil says, the tally, the run, lately; those left shown move up), and
how tall the chat box and the map are. The chat box is at the top, so it never moves: lay OBS's
chat over it, where the panel says it is (x, y, width, height in the 1920x1080 picture, scaled
with the window). Each change shows at once, no Save needed, and is kept for the next game
(`panel_side`, `column_hide`, `chat_height`, `map_height`).

The View section's pictures (the map as she knows it, the game, the stream's window) are made
by the game only while a page shows them: its View section unfolded and the page in sight. OBS
has its own preview; with the section folded, they cost the game nothing.

Each section folds to its title, can be dragged to the other column, and can open in a window of
its own (live, like the main page). The column split can be dragged too. The layout is kept in
the browser; *Reset layout* puts it back.

## Reaching it from elsewhere

- **On the LAN:** the default bind (`0.0.0.0:7878`) with the token. Plain HTTP: fine at home,
  never port-forwarded. Under WSL2 the LAN reaches it only with mirrored networking or a port
  proxy on Windows.
- **Across the web:** put it behind a tunnel or reverse proxy (it works at a hostname's root or
  under a path, `https://.../doom/`), bound to `127.0.0.1` so the tunnel is the only way in. The
  token is still needed on every call. Each action is logged with who sent it: the
  `Cf-Access-Authenticated-User-Email` header when a Cloudflare Access login gives it, else the
  caller's address. Only trust that name when bound to 127.0.0.1 behind the tunnel.

The design and its stages are in [design/console-plan.md](design/console-plan.md).
