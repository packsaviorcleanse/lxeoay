// 📡 Trading signals: https://194-242-56-10.sslip.io/m/gh
// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Quarkboy

//! DSDA-Doom, in-process: the game's own C code built as a library (`dsda/evil_api.c` and
//! DSDA-Doom's sources; see `dsda/README.md`), run a tic at a time, its state read straight
//! out of memory. One game a process (the engine is all globals).

use libloading::Library;
use std::cell::RefCell;
use std::ffi::{c_char, c_int, c_ulong, CString};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

/// Thing flags (`mobj_t.flags`) the adapter looks at.
pub const MF_SHOOTABLE: u64 = 0x4;
pub const MF_CORPSE: u64 = 0x100000;

/// A thing as the game has it (`evil_mobj`).
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct Mobj {
    pub id: c_int,
    pub kind: c_int,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub momx: f64,
    pub momy: f64,
    pub momz: f64,
    pub angle: f64,
    pub radius: f64,
    pub height: f64,
    pub health: c_int,
    pub flags: u64,
    /// a missile: the type of what fired it (-1: none)
    pub owner_type: c_int,
    /// its state now (an index into the game's states: what it's doing)
    pub state: c_int,
    /// a monster: it's after the player
    pub after_her: c_int,
    /// a monster: tics into its missile attack (-1: not attacking)
    pub attack: c_int,
    /// hers (the player the calls are about): her body, or a missile she fired
    pub mine: c_int,
}

/// The player (`evil_player`).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PlayerState {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub angle: f64,
    pub momx: f64,
    pub momy: f64,
    pub momz: f64,
    pub health: c_int,
    pub armor: c_int,
    pub readyweapon: c_int,
    pub pendingweapon: c_int,
    /// by weapontype_t: fist, pistol, shotgun, chaingun, missile, plasma, bfg, chainsaw, SSG
    pub weaponowned: [c_int; 9],
    /// clip, shell, cell, missile
    pub ammo: [c_int; 4],
    /// blue card, yellow card, red card, blue skull, yellow skull, red skull
    pub cards: [c_int; 6],
    pub ironfeet: c_int,
    pub playerstate: c_int,
    pub damagecount: c_int,
    pub allmap: c_int,
    /// when the game last gave her a message (-1: never)
    pub message_tic: c_int,
    /// ...and what it said (nul-terminated)
    pub message: [c_char; 96],
    /// 0 none, 1 green, 2 blue
    pub armortype: c_int,
    pub backpack: c_int,
    /// berserk this level
    pub strength: c_int,
}

/// Where the game is (`evil_status`).
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct Status {
    pub gametic: c_int,
    pub gamestate: c_int,
    pub gameaction: c_int,
    pub exited: c_int,
    pub secret: c_int,
    pub items: c_int,
    pub total_items: c_int,
    pub kills: c_int,
    pub total_kills: c_int,
    pub secrets: c_int,
    pub total_secrets: c_int,
}

/// (`evil_tic`'s: a weapon press for the very gun its number says, not turned into the slot's
/// best one)
const EVIL_EXACT: i32 = 0x100;

/// A tic's command for the player, as a ticcmd has it.
#[derive(Clone, Copy, Default, Debug)]
pub struct TicCmd {
    /// -50..50 (a run)
    pub forward: i32,
    /// -50..50, positive to the right
    pub side: i32,
    /// angleturn: the turn <<16, positive to the left
    pub turn: i32,
    pub attack: bool,
    pub use_: bool,
    /// switch to this weapon slot (1-7), 0 for none
    pub weapon: i32,
    /// the very gun the press is for (`Controls::exact`)
    pub exact: Option<i32>,
}

const BT_ATTACK: i32 = 1;
const BT_USE: i32 = 2;
const BT_CHANGE: i32 = 4;
const BT_WEAPONSHIFT: i32 = 3;

impl TicCmd {
    /// (forwardmove, sidemove, angleturn, buttons) as `evil_tic` and `evil_cmd` take them
    pub(crate) fn encoded(&self) -> (c_int, c_int, c_int, c_int) {
        let mut buttons = 0;
        if self.attack {
            buttons |= BT_ATTACK;
        }
        if self.use_ {
            buttons |= BT_USE;
        }
        if let Some(gun) = self.exact.filter(|g| (0..=8).contains(g)) {
            buttons |= BT_CHANGE | EVIL_EXACT | (gun << BT_WEAPONSHIFT);
        } else if (1..=7).contains(&self.weapon) {
            buttons |= BT_CHANGE | ((self.weapon - 1) << BT_WEAPONSHIFT);
        }
        (
            self.forward.clamp(-50, 50),
            self.side.clamp(-50, 50),
            self.turn.clamp(-32768, 32767),
            buttons,
        )
    }
}

/// What `evil_api.c` calls itself (`EVIL_ABI` there): raised, there and here together, whenever
/// a call's arguments or one of the structs above changes its meaning.
const EVIL_ABI: c_int = 3;

/// (said when the library isn't the one this program was built against)
const REBUILD: &str = "the engine library doesn't match this program ({}): build them from the \
                       same source (tools/build-engine.sh, then cargo build)";

/// Initial capacity for bulk engine queries; grown when the level needs more.
const INITIAL_QUERY_CAPACITY: usize = 1024;

type InitFn = unsafe extern "C" fn(c_int, *mut *mut c_char) -> c_int;
type NewGameFn = unsafe extern "C" fn(c_int, c_int, c_int, c_int);
type GodFn = unsafe extern "C" fn(c_int);
type SeedFn = unsafe extern "C" fn(c_int, c_ulong);
type TicFn = unsafe extern "C" fn(c_int, c_int, c_int, c_int);
type WarpFn = unsafe extern "C" fn(f64, f64, f64) -> c_int;
type DrawFn = unsafe extern "C" fn(*mut u8, c_int) -> c_int;
type StatusFn = unsafe extern "C" fn(*mut Status);
type SectorsFn = unsafe extern "C" fn(*mut f64, c_int) -> c_int;
type MobjsFn = unsafe extern "C" fn(*mut Mobj, c_int) -> c_int;
type PlayerFn = unsafe extern "C" fn(*mut PlayerState);
type PowerFn = unsafe extern "C" fn(c_int, c_int);
type SoundFn = unsafe extern "C" fn(c_int);
type SpawnFn = unsafe extern "C" fn(c_int, f64, f64, f64, c_int) -> c_int;
type PelletsFn = unsafe extern "C" fn(*mut c_int);
type GiveFn = unsafe extern "C" fn(c_int, c_int, c_int, c_int, c_int, c_int, c_int, c_int, c_int);
type ClearFn = unsafe extern "C" fn() -> c_int;
type ResetIdsFn = unsafe extern "C" fn();
type HitsFn = unsafe extern "C" fn(*mut c_int, c_int) -> c_int;
type SoundsFn = unsafe extern "C" fn(*mut c_int, c_int) -> c_int;
type SfxNameFn = unsafe extern "C" fn(c_int, *mut c_char, c_int) -> c_int;
type MobjSoundsFn = unsafe extern "C" fn(c_int, *mut c_int) -> c_int;
type GrabSoundFn = unsafe extern "C" fn(*mut i16, c_int) -> c_int;
type SoundRateFn = unsafe extern "C" fn() -> c_int;
type VolumeFn = unsafe extern "C" fn(c_int, c_int, c_int);
type GetVolumeFn = unsafe extern "C" fn(*mut c_int);
type PresentFn = unsafe extern "C" fn(c_int);
type PlainFn = unsafe extern "C" fn();
type MenuFn = unsafe extern "C" fn(c_int, c_int);
type ScreenFn = unsafe extern "C" fn(*mut c_int);
type TitleFn = unsafe extern "C" fn(*mut c_char, c_int) -> c_int;
type DrawAtFn = unsafe extern "C" fn(*mut u8, c_int, f64) -> c_int;
type IconFn = unsafe extern "C" fn(*const u32, c_int, c_int);
type DrawAsFn = unsafe extern "C" fn(c_int, *mut u8, c_int, f64, *mut c_int) -> c_int;
type CmdFn = unsafe extern "C" fn(c_int, c_int, c_int, c_int, c_int);

/// A co-op or deathmatch game's calls (`evil_players`, `evil_mode`, `evil_frags`, `evil_as`,
/// `evil_cmd`, `evil_draw_as`).
struct CoopFns {
    players: unsafe extern "C" fn(c_int),
    mode: unsafe extern "C" fn(c_int),
    frags: unsafe extern "C" fn(*mut c_int),
    as_: unsafe extern "C" fn(c_int),
    cmd: CmdFn,
    draw_as: DrawAsFn,
}

/// The watcher's window, the game's SDL's (evil_window_*): none in a library from before it.
struct WindowFns {
    open:
        unsafe extern "C" fn(*const c_char, c_int, c_int, c_int, c_int, c_int, *mut c_int) -> c_int,
    show: unsafe extern "C" fn(*const u32, c_int, c_int),
    events: unsafe extern "C" fn(*mut c_int, c_int) -> c_int,
    title: unsafe extern "C" fn(*const c_char),
    close: unsafe extern "C" fn(),
}

/// The watcher's window as it's asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowSpec {
    /// its size (width, height); none: the picture's own
    pub size: Option<(usize, usize)>,
    /// a frame shown at the screen's refresh (else when it's ready, kept to the refresh by the
    /// clock)
    pub vsync: bool,
    /// the whole screen, the desktop's resolution, borderless
    pub fullscreen: bool,
}

impl Default for WindowSpec {
    fn default() -> WindowSpec {
        WindowSpec {
            size: None,
            vsync: true,
            fullscreen: false,
        }
    }
}

/// The largest window.
pub const MAX_WINDOW: (usize, usize) = (7680, 4320);
/// The largest the game's drawn (what `draw_at` has room for).
pub const MAX_RENDER: (usize, usize) = (3840, 2880);

impl WindowSpec {
    /// "1280x720" read, 320x200 at the least and `max` at the most.
    pub fn parse_size(s: &str, max: (usize, usize)) -> Result<(usize, usize), String> {
        let bad = || {
            format!(
                "a size: WIDTHxHEIGHT, 320x200 to {}x{} ({s:?})",
                max.0, max.1
            )
        };
        let (w, h) = s.trim().split_once(['x', 'X']).ok_or_else(bad)?;
        let (w, h): (usize, usize) = (
            w.trim().parse().map_err(|_| bad())?,
            h.trim().parse().map_err(|_| bad())?,
        );
        if !(320..=max.0).contains(&w) || !(200..=max.1).contains(&h) {
            return Err(bad());
        }
        Ok((w, h))
    }
}

/// The watcher's window as it opened.
#[derive(Clone, Copy, Debug)]
pub struct WindowInfo {
    /// showing a frame waits for the screen's refresh
    pub vsync: bool,
    /// the screen's rate (Hz), 0 unknown
    pub refresh: i32,
}

/// SDL's scancodes kept of the keyboard (the keys a game uses are all well under it).
const INPUT_KEYS: usize = 512;

type InputFn = unsafe extern "C" fn(*mut u8, c_int, *mut c_int, c_int) -> c_int;

/// The keyboard and mouse at the window (`Dsda::window_input`).
#[derive(Clone, Debug, Default)]
pub struct Input {
    /// the window has the keyboard
    pub focused: bool,
    /// by SDL scancode: 1 held
    pub keys: Vec<u8>,
    /// moved since last asked (right and down positive)
    pub mouse: (i32, i32),
    /// held: bit 0 left, 1 middle, 2 right
    pub buttons: i32,
}

impl Input {
    pub fn held(&self, scancode: usize) -> bool {
        self.keys.get(scancode).is_some_and(|&k| k != 0)
    }
}

/// What happened at the watcher's window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowEvent {
    /// a key pressed: its SDL keycode
    Key(i32),
    /// the wheel turned, up positive
    Wheel(i32),
    /// shut, or the program asked to quit
    Close,
    /// the play window's (`play_open`): a key, the wheel, shut
    PlayKey(i32),
    PlayWheel(i32),
    PlayClose,
}

/// The screen as the game has it (evil_screen): Doom's own screens, the stream's.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Screen {
    /// 0 a level, 1 the tally, 2 a finale, 3 the title
    pub state: i32,
    /// a melt under way or due (the game held: evil_wipe_tic, not a tic)
    pub wiping: bool,
    pub menu: bool,
    /// the move on to the next level held, for the caller to start it
    pub held: bool,
    /// waiting for a press (the tally counted; Doom II's finale text all shown)
    pub waiting: bool,
    /// the menu's current item
    pub item: i32,
}

static LOADED: AtomicBool = AtomicBool::new(false);

pub struct Dsda {
    /// The C API writes interleaved floor/ceiling values. Keep its staging buffer across tics.
    sector_buffer: RefCell<Vec<f64>>,
    new_game_fn: NewGameFn,
    god_fn: GodFn,
    seed_fn: SeedFn,
    tic_fn: TicFn,
    warp_fn: WarpFn,
    draw_fn: DrawFn,
    status_fn: StatusFn,
    sectors_fn: SectorsFn,
    mobjs_fn: MobjsFn,
    player_fn: PlayerFn,
    /// (none in a library from before it was added)
    power_fn: Option<PowerFn>,
    sound_fn: Option<SoundFn>,
    /// (arenas; none in an older library)
    spawn_fn: Option<SpawnFn>,
    give_fn: Option<GiveFn>,
    ready_fn: Option<unsafe extern "C" fn(c_int)>,
    /// the game saved to a slot and put back (`evil_save`, `evil_restore`, `evil_forget`): the
    /// ultra instinct's look ahead
    save_fn: Option<unsafe extern "C" fn(c_int) -> c_int>,
    restore_fn: Option<unsafe extern "C" fn(c_int) -> c_int>,
    forget_fn: Option<unsafe extern "C" fn(c_int)>,
    /// a saved game as bytes, out of one process and into another (`evil_frame_get`,
    /// `evil_frame_put`): the ultra instinct's workers
    frame_get_fn: Option<unsafe extern "C" fn(c_int, *mut u8, c_int) -> c_int>,
    frame_put_fn: Option<unsafe extern "C" fn(c_int, *const u8, c_int) -> c_int>,
    /// `evil_restore_quick`: a game put back the long way every time, or the quick way
    quick_fn: Option<unsafe extern "C" fn(c_int)>,
    /// `evil_record` and `evil_record_end`: a run recorded as a demo
    record_fn: Option<unsafe extern "C" fn(c_int, c_int, c_int, c_int) -> c_int>,
    record_end_fn: Option<unsafe extern "C" fn(*const c_char) -> c_int>,
    /// the nearest monster she has a line of sight to (`evil_nearest_seen`)
    seen_fn: Option<unsafe extern "C" fn(*mut f64) -> c_int>,
    clear_fn: Option<ClearFn>,
    reset_ids_fn: Option<ResetIdsFn>,
    hits_fn: Option<HitsFn>,
    pellets_fn: Option<PelletsFn>,
    sounds_fn: Option<SoundsFn>,
    sfx_name_fn: Option<SfxNameFn>,
    mobj_sounds_fn: Option<MobjSoundsFn>,
    grab_sound_fn: Option<GrabSoundFn>,
    sound_rate_fn: Option<SoundRateFn>,
    volume_fn: Option<VolumeFn>,
    fov_fns: Option<(unsafe extern "C" fn(c_int), unsafe extern "C" fn() -> c_int)>,
    palette_fn: Option<unsafe extern "C" fn() -> c_int>,
    get_volume_fn: Option<GetVolumeFn>,
    present_fn: Option<PresentFn>,
    title_fn: Option<PlainFn>,
    wipe_tic_fn: Option<PlainFn>,
    menu_fn: Option<MenuFn>,
    screen_fn: Option<ScreenFn>,
    exit_fn: Option<PresentFn>,
    level_title_fn: Option<TitleFn>,
    /// (none in a library from before it was added)
    finale_text_fn: Option<TitleFn>,
    draw_at_fn: Option<DrawAtFn>,
    window_fns: Option<WindowFns>,
    /// (none in a library from before it was added)
    window_icon_fn: Option<IconFn>,
    window_input_fn: Option<InputFn>,
    listen_fn: Option<unsafe extern "C" fn(c_int)>,
    play_open_fn: Option<unsafe extern "C" fn(*const c_char, c_int, c_int, c_int, c_int) -> c_int>,
    play_show_fn: Option<unsafe extern "C" fn(*const u32, c_int, c_int)>,
    play_fullscreen_fn: Option<unsafe extern "C" fn(c_int) -> c_int>,
    coop: CoopFns,
    /// what a frame's drawn into, kept across frames
    draw_buffer: RefCell<Vec<u8>>,
    /// (the game keeps pointers into its arguments, and it's never unloaded, as below: they're
    /// never freed either, or its globals would point at nothing once this was dropped)
    _argv: std::mem::ManuallyDrop<Vec<CString>>,
    _argv_ptrs: std::mem::ManuallyDrop<Vec<*mut c_char>>,
    /// (last: the functions above point into it)
    /// (never unloaded: the game's threads, SDL's sound one among them, go on calling into it
    /// after the last of ours has done with it. Unloaded when a recorded episode ended, with
    /// the video still being closed: the sound thread's next call was into nothing, a segfault,
    /// the sound never put with the video)
    _lib: std::mem::ManuallyDrop<Library>,
}

/// An environment variable set (or, with no value, taken away) for the game and its SDL to
/// read as they start: where its files are, which drivers. Here with the rest of what's
/// unsafe about the game, and for the same reason: C reads it.
///
/// Only from where the process is one thread: `main`'s reading of its arguments, and
/// `Engine::new`, before the game is loaded and before any thread of ours is begun (the GPT
/// stand-in's waits for `neuro::gpt::go`, after it). Another thread reading the environment
/// while it's written is undefined behaviour, which is why the 2024 edition makes these unsafe.
pub fn set_env(var: &str, value: Option<&std::ffi::OsStr>) {
    // SAFETY: as above: no other thread exists at any of the calls.
    unsafe {
        match value {
            Some(v) => std::env::set_var(var, v),
            None => std::env::remove_var(var),
        }
    }
}

/// The library's function called `name`, as the function type `T`.
///
/// # Safety
/// `T` is a function pointer type, and the function of that name in `evil_api.c` has exactly
/// that signature: nothing checks it but `evil_abi` (`Dsda::load`), which vouches for the
/// library being built from the same source as this.
unsafe fn get<T: Copy>(lib: &Library, name: &[u8]) -> Result<T, String> {
    // SAFETY: the caller's, as above.
    unsafe { lib.get::<T>(name) }
        .map(|s| *s)
        .map_err(|e| format!("{}: {e}", String::from_utf8_lossy(name)))
}

impl Drop for Dsda {
    fn drop(&mut self) {
        // (the watcher's window, if one's open, shut with the game it shows)
        self.window_close();
    }
}

impl Dsda {
    /// Load the library and set the game up (`args` as for dsda-doom.exe: -iwad and so on);
    /// `dll_dirs`: where else its own libraries are (Windows: MSYS2's SDL2 and the rest).
    /// Once a process.
    pub fn load(lib: &Path, dll_dirs: &[&Path], args: &[String]) -> Result<Self, String> {
        if LOADED.swap(true, Ordering::SeqCst) {
            return Err("DSDA-Doom is already loaded in this process (one game a process)".into());
        }
        // (a load that failed before the game was set up hasn't used the process's one go)
        Self::load_once(lib, dll_dirs, args).inspect_err(|_| LOADED.store(false, Ordering::SeqCst))
    }

    /// (`load`'s work: every error it returns is from before `evil_init` is called)
    fn load_once(lib: &Path, dll_dirs: &[&Path], args: &[String]) -> Result<Self, String> {
        let lib =
            open_library(lib, dll_dirs).map_err(|e| format!("loading {}: {e}", lib.display()))?;
        // (the library and this program agree on the calls and the structs, or nothing's called)
        {
            // SAFETY: the symbol, if the library has it, is `int evil_abi(int *)`, which
            // writes four ints.
            let abi_fn =
                unsafe { get::<unsafe extern "C" fn(*mut c_int) -> c_int>(&lib, b"evil_abi") };
            let Ok(abi_fn) = abi_fn else {
                return Err(REBUILD.replace("{}", "it's from before the two were checked"));
            };
            let mut theirs = [0 as c_int; 4];
            // SAFETY: room for the four ints it writes.
            unsafe { abi_fn(theirs.as_mut_ptr()) };
            let ours = [
                EVIL_ABI,
                std::mem::size_of::<Mobj>() as c_int,
                std::mem::size_of::<PlayerState>() as c_int,
                std::mem::size_of::<Status>() as c_int,
            ];
            if theirs != ours {
                return Err(REBUILD.replace(
                    "{}",
                    &format!(
                        "its version and structs are {theirs:?}, this program's {ours:?} \
                         (version; a thing's, the player's, the status's bytes)"
                    ),
                ));
            }
        }
        // SAFETY: each symbol is the function of that name in evil_api.c, with this signature.
        let (
            init_fn,
            new_game_fn,
            god_fn,
            seed_fn,
            tic_fn,
            warp_fn,
            draw_fn,
            status_fn,
            sectors_fn,
            mobjs_fn,
            player_fn,
        ) = unsafe {
            (
                get::<InitFn>(&lib, b"evil_init")?,
                get::<NewGameFn>(&lib, b"evil_new_game")?,
                get::<GodFn>(&lib, b"evil_god")?,
                get::<SeedFn>(&lib, b"evil_seed")?,
                get::<TicFn>(&lib, b"evil_tic")?,
                get::<WarpFn>(&lib, b"evil_warp")?,
                get::<DrawFn>(&lib, b"evil_draw")?,
                get::<StatusFn>(&lib, b"evil_get_status")?,
                get::<SectorsFn>(&lib, b"evil_sectors")?,
                get::<MobjsFn>(&lib, b"evil_mobjs")?,
                get::<PlayerFn>(&lib, b"evil_player_state")?,
            )
        };
        // SAFETY: as above: evil_players(int), evil_as(int), evil_cmd's and evil_draw_as's
        // signatures (EVIL_ABI 2 on).
        let coop = unsafe {
            CoopFns {
                players: get::<unsafe extern "C" fn(c_int)>(&lib, b"evil_players")?,
                mode: get::<unsafe extern "C" fn(c_int)>(&lib, b"evil_mode")?,
                frags: get::<unsafe extern "C" fn(*mut c_int)>(&lib, b"evil_frags")?,
                as_: get::<unsafe extern "C" fn(c_int)>(&lib, b"evil_as")?,
                cmd: get::<CmdFn>(&lib, b"evil_cmd")?,
                draw_as: get::<DrawAsFn>(&lib, b"evil_draw_as")?,
            }
        };
        // SAFETY: as above, evil_power's signature; optional, an older library hasn't it.
        let power_fn = unsafe { get::<PowerFn>(&lib, b"evil_power") }.ok();
        // SAFETY: as above (evil_sound(int)).
        let sound_fn = unsafe { get::<SoundFn>(&lib, b"evil_sound") }.ok();
        // SAFETY: as above, evil_spawn's and evil_give's signatures; optional.
        let spawn_fn = unsafe { get::<SpawnFn>(&lib, b"evil_spawn") }.ok();
        let give_fn = unsafe { get::<GiveFn>(&lib, b"evil_give") }.ok();
        // SAFETY: the symbol, if the library has it, is `void evil_ready(int)`.
        let ready_fn = unsafe { get::<unsafe extern "C" fn(c_int)>(&lib, b"evil_ready") }.ok();
        // SAFETY: the symbols, if the library has them, are `int evil_save(int)`,
        // `int evil_restore(int)` and `void evil_forget(int)`.
        let save_fn =
            unsafe { get::<unsafe extern "C" fn(c_int) -> c_int>(&lib, b"evil_save") }.ok();
        let restore_fn =
            unsafe { get::<unsafe extern "C" fn(c_int) -> c_int>(&lib, b"evil_restore") }.ok();
        let forget_fn = unsafe { get::<unsafe extern "C" fn(c_int)>(&lib, b"evil_forget") }.ok();
        // SAFETY: the symbols, if the library has them, are `int evil_frame_get(int,
        // unsigned char *, int)` and `int evil_frame_put(int, const unsigned char *, int)`.
        let frame_get_fn = unsafe {
            get::<unsafe extern "C" fn(c_int, *mut u8, c_int) -> c_int>(&lib, b"evil_frame_get")
        }
        .ok();
        let frame_put_fn = unsafe {
            get::<unsafe extern "C" fn(c_int, *const u8, c_int) -> c_int>(&lib, b"evil_frame_put")
        }
        .ok();
        // SAFETY: the symbol, if the library has it, is `int evil_nearest_seen(double *)`.
        let seen_fn =
            unsafe { get::<unsafe extern "C" fn(*mut f64) -> c_int>(&lib, b"evil_nearest_seen") }
                .ok();
        // SAFETY: as above, evil_clear_items's signature; optional.
        let clear_fn = unsafe { get::<ClearFn>(&lib, b"evil_clear_items") }.ok();
        // SAFETY: as above, evil_reset_ids's signature; optional.
        let reset_ids_fn = unsafe { get::<ResetIdsFn>(&lib, b"evil_reset_ids") }.ok();
        // SAFETY: as above, evil_hits_since's signature; optional.
        let hits_fn = unsafe { get::<HitsFn>(&lib, b"evil_hits_since") }.ok();
        // SAFETY: as above, evil_pellets_so_far(int*); optional.
        let pellets_fn = unsafe { get::<PelletsFn>(&lib, b"evil_pellets_so_far") }.ok();
        // SAFETY: as above, evil_sounds_since's and evil_sfx_name's signatures; optional.
        let sounds_fn = unsafe { get::<SoundsFn>(&lib, b"evil_sounds_since") }.ok();
        let mobj_sounds_fn = unsafe { get::<MobjSoundsFn>(&lib, b"evil_mobj_sounds") }.ok();
        let sfx_name_fn = unsafe { get::<SfxNameFn>(&lib, b"evil_sfx_name") }.ok();
        // SAFETY: as above, evil_grab_sound's signature; optional.
        let grab_sound_fn = unsafe { get::<GrabSoundFn>(&lib, b"evil_grab_sound") }.ok();
        // SAFETY: as above, evil_sound_rate's signature; optional.
        let sound_rate_fn = unsafe { get::<SoundRateFn>(&lib, b"evil_sound_rate") }.ok();
        // SAFETY: as above, evil_volume's and evil_get_volume's signatures; optional.
        let volume_fn = unsafe { get::<VolumeFn>(&lib, b"evil_volume") }.ok();
        let get_volume_fn = unsafe { get::<GetVolumeFn>(&lib, b"evil_get_volume") }.ok();
        // SAFETY: as above: `void evil_fov_set(int)` and `int evil_fov_get(void)`; optional.
        // SAFETY: as above: `int evil_palette(void)`; optional.
        let palette_fn =
            unsafe { get::<unsafe extern "C" fn() -> c_int>(&lib, b"evil_palette") }.ok();
        let fov_fns = unsafe {
            get::<unsafe extern "C" fn(c_int)>(&lib, b"evil_fov_set")
                .ok()
                .zip(get::<unsafe extern "C" fn() -> c_int>(&lib, b"evil_fov_get").ok())
        };
        // SAFETY: as above, the presentation's calls' signatures (evil_present, evil_title,
        // evil_wipe_tic, evil_menu, evil_screen); optional.
        let present_fn = unsafe { get::<PresentFn>(&lib, b"evil_present") }.ok();
        let title_fn = unsafe { get::<PlainFn>(&lib, b"evil_title") }.ok();
        let wipe_tic_fn = unsafe { get::<PlainFn>(&lib, b"evil_wipe_tic") }.ok();
        let menu_fn = unsafe { get::<MenuFn>(&lib, b"evil_menu") }.ok();
        let screen_fn = unsafe { get::<ScreenFn>(&lib, b"evil_screen") }.ok();
        // SAFETY: as above, evil_exit(int); optional.
        let exit_fn = unsafe { get::<PresentFn>(&lib, b"evil_exit") }.ok();
        // SAFETY: as above, evil_level_title(char*, int); optional.
        let level_title_fn = unsafe { get::<TitleFn>(&lib, b"evil_level_title") }.ok();
        let finale_text_fn = unsafe { get::<TitleFn>(&lib, b"evil_finale_text") }.ok();
        // SAFETY: as above, evil_draw_at's signature; optional.
        let draw_at_fn = unsafe { get::<DrawAtFn>(&lib, b"evil_draw_at") }.ok();
        // SAFETY: as above, the evil_window_* functions' signatures, all or none; optional.
        let window_fns = (|| -> Result<WindowFns, String> {
            Ok(unsafe {
                WindowFns {
                    open: get::<
                        unsafe extern "C" fn(
                            *const c_char,
                            c_int,
                            c_int,
                            c_int,
                            c_int,
                            c_int,
                            *mut c_int,
                        ) -> c_int,
                    >(&lib, b"evil_window_open")?,
                    show: get::<unsafe extern "C" fn(*const u32, c_int, c_int)>(
                        &lib,
                        b"evil_window_show",
                    )?,
                    events: get::<unsafe extern "C" fn(*mut c_int, c_int) -> c_int>(
                        &lib,
                        b"evil_window_events",
                    )?,
                    title: get::<unsafe extern "C" fn(*const c_char)>(&lib, b"evil_window_title")?,
                    close: get::<unsafe extern "C" fn()>(&lib, b"evil_window_close")?,
                }
            })
        })()
        .ok();
        // SAFETY: as above, evil_window_icon's signature; optional.
        let window_icon_fn = unsafe { get::<IconFn>(&lib, b"evil_window_icon") }.ok();
        // SAFETY: as above, evil_window_input's signature; optional (an older library: no
        // human player).
        let window_input_fn = unsafe { get::<InputFn>(&lib, b"evil_window_input") }.ok();
        // SAFETY: as above, `void evil_listen(int)`; optional (an older library: player 1's ears).
        let listen_fn = unsafe { get::<unsafe extern "C" fn(c_int)>(&lib, b"evil_listen") }.ok();
        // SAFETY: as above, the play window's (evil_play_open, evil_play_show); optional.
        let play_open_fn = unsafe {
            get::<unsafe extern "C" fn(*const c_char, c_int, c_int, c_int, c_int) -> c_int>(
                &lib,
                b"evil_play_open",
            )
        }
        .ok();
        // SAFETY: as above, `int evil_play_fullscreen(int)`; optional.
        let play_fullscreen_fn =
            unsafe { get::<unsafe extern "C" fn(c_int) -> c_int>(&lib, b"evil_play_fullscreen") }
                .ok();
        let play_show_fn = unsafe {
            get::<unsafe extern "C" fn(*const u32, c_int, c_int)>(&lib, b"evil_play_show")
        }
        .ok();
        let argv: Vec<CString> = std::iter::once("evil".to_string())
            .chain(args.iter().cloned())
            .map(CString::new)
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())?;
        let mut argv_ptrs: Vec<*mut c_char> = argv.iter().map(|a| a.as_ptr().cast_mut()).collect();
        // SAFETY: argv and its pointers live in the returned value, as long as the game.
        unsafe { init_fn(argv_ptrs.len() as c_int, argv_ptrs.as_mut_ptr()) };
        Ok(Self {
            sector_buffer: RefCell::new(vec![0.0; 2 * INITIAL_QUERY_CAPACITY]),
            new_game_fn,
            god_fn,
            seed_fn,
            tic_fn,
            warp_fn,
            draw_fn,
            status_fn,
            sectors_fn,
            mobjs_fn,
            player_fn,
            power_fn,
            sound_fn,
            spawn_fn,
            give_fn,
            ready_fn,
            save_fn,
            restore_fn,
            forget_fn,
            frame_get_fn,
            frame_put_fn,
            // SAFETY: the symbol, if the library has it, is `void evil_restore_quick(int)`.
            // SAFETY: the symbols, if the library has them, are `int evil_record(int, int,
            // int, int)` and `int evil_record_end(const char *)`.
            record_fn: unsafe {
                get::<unsafe extern "C" fn(c_int, c_int, c_int, c_int) -> c_int>(
                    &lib,
                    b"evil_record",
                )
            }
            .ok(),
            record_end_fn: unsafe {
                get::<unsafe extern "C" fn(*const c_char) -> c_int>(&lib, b"evil_record_end")
            }
            .ok(),
            quick_fn: unsafe { get::<unsafe extern "C" fn(c_int)>(&lib, b"evil_restore_quick") }
                .ok(),
            seen_fn,
            clear_fn,
            reset_ids_fn,
            hits_fn,
            pellets_fn,
            sounds_fn,
            sfx_name_fn,
            mobj_sounds_fn,
            grab_sound_fn,
            sound_rate_fn,
            volume_fn,
            fov_fns,
            palette_fn,
            get_volume_fn,
            present_fn,
            title_fn,
            wipe_tic_fn,
            menu_fn,
            screen_fn,
            exit_fn,
            level_title_fn,
            finale_text_fn,
            draw_at_fn,
            window_fns,
            window_icon_fn,
            window_input_fn,
            listen_fn,
            play_open_fn,
            play_show_fn,
            play_fullscreen_fn,
            coop,
            draw_buffer: RefCell::new(Vec::new()),
            _argv: std::mem::ManuallyDrop::new(argv),
            _argv_ptrs: std::mem::ManuallyDrop::new(argv_ptrs),
            _lib: std::mem::ManuallyDrop::new(lib),
        })
    }

    /// A new game on the map (Doom: episode 1-4, map 1-9; Doom II: episode 1, map 1-32);
    /// skill 1-5. It starts on the next tic.
    pub fn new_game(&self, skill: i32, episode: i32, map: i32, no_monsters: bool) {
        // SAFETY: plain values into the game; see `load`.
        unsafe { (self.new_game_fn)(skill, episode, map, c_int::from(no_monsters)) }
    }

    /// Give her power `power` (0 invulnerability .. 5 the light amplification visor) for `tics`;
    /// false if the library hasn't the call.
    pub fn power(&self, power: i32, tics: i32) -> bool {
        let Some(f) = self.power_fn else { return false };
        // SAFETY: plain values into the game; see `load`.
        unsafe { f(power, tics) };
        true
    }

    /// The game's sound for the next `samples` sample frames, mixed now (16-bit stereo,
    /// interleaved), and its sample rate; None without -evilsoundcap (or the call).
    pub fn grab_sound(&self, samples: usize) -> Option<(u32, Vec<i16>)> {
        let f = self.grab_sound_fn?;
        let mut out = vec![0i16; samples * 2];
        // SAFETY: out holds 2 * samples shorts, all the call writes; see `load`.
        let rate = unsafe { f(out.as_mut_ptr(), c_int::try_from(samples).ok()?) };
        u32::try_from(rate)
            .ok()
            .filter(|&r| r > 0)
            .map(|r| (r, out))
    }

    /// The sound's sample rate (None without the call, or no sound).
    pub fn sound_rate(&self) -> Option<u32> {
        let f = self.sound_rate_fn?;
        // SAFETY: no arguments; see `load`.
        u32::try_from(unsafe { f() }).ok().filter(|&r| r > 0)
    }

    /// The loudness: the game's sfx and music volumes (0-15) and the master over the mix (0-100).
    /// None without the call.
    pub fn volume(&self) -> Option<[i32; 3]> {
        let f = self.get_volume_fn?;
        let mut out = [0 as c_int; 3];
        // SAFETY: room for the three it writes; see `load`.
        unsafe { f(out.as_mut_ptr()) };
        Some(out)
    }

    /// Doom's own screens on or off (the presentation: see evil_api.c). False: the library
    /// hasn't them.
    pub fn present(&self, on: bool) -> bool {
        let Some(f) = self.present_fn else {
            return false;
        };
        // SAFETY: a plain value into the game; see `load`.
        unsafe { f(c_int::from(on)) };
        true
    }

    /// The title card, held.
    pub fn title(&self) {
        if let Some(f) = self.title_fn {
            // SAFETY: no arguments; see `load`.
            unsafe { f() };
        }
    }

    /// A tic of the melt, the game held.
    pub fn wipe_tic(&self) {
        if let Some(f) = self.wipe_tic_fn {
            // SAFETY: no arguments; see `load`.
            unsafe { f() };
        }
    }

    /// The menu driven: 0 open, 1 the skull to item `arg`, 2 choose, 3 shut.
    pub fn menu(&self, action: i32, arg: i32) {
        if let Some(f) = self.menu_fn {
            // SAFETY: plain values into the game; see `load`.
            unsafe { f(action, arg) };
        }
    }

    /// The level left by its exit (`secret`: the secret one), as a switch leaves it. False: the
    /// library hasn't the call.
    pub fn exit(&self, secret: bool) -> bool {
        let Some(f) = self.exit_fn else { return false };
        // SAFETY: a plain value into the game; see `load`.
        unsafe { f(c_int::from(secret)) };
        true
    }

    /// The level's title as the automap has it ("level 7: dead simple"); None without the call
    /// or outside a level.
    pub fn level_title(&self) -> Option<String> {
        let f = self.level_title_fn?;
        let mut buf = vec![0 as c_char; 128];
        // SAFETY: the buffer's size given; it writes at most that, ended; see `load`.
        let n = unsafe { f(buf.as_mut_ptr(), buf.len() as c_int) };
        let bytes: Vec<u8> = buf
            .iter()
            .take(usize::try_from(n).ok()?)
            .map(|&c| c as u8)
            .collect();
        Some(String::from_utf8_lossy(&bytes).into_owned()).filter(|t| !t.is_empty())
    }

    /// The finale's text while one shows it (an episode's end, Doom II's story between levels),
    /// as much as it's typed out on screen yet; None without the call, with no finale up, or
    /// none of it shown yet.
    pub fn finale_text(&self) -> Option<String> {
        let f = self.finale_text_fn?;
        let mut buf = vec![0 as c_char; 4096];
        // SAFETY: the buffer's size given; it writes at most that, ended; see `load`.
        let n = unsafe { f(buf.as_mut_ptr(), buf.len() as c_int) };
        let bytes: Vec<u8> = buf
            .iter()
            .take(usize::try_from(n).ok()?)
            .map(|&c| c as u8)
            .collect();
        Some(String::from_utf8_lossy(&bytes).into_owned()).filter(|t| !t.trim().is_empty())
    }

    /// The screen as it stands; None without the call.
    pub fn screen(&self) -> Option<Screen> {
        let f = self.screen_fn?;
        let mut o = [0 as c_int; 6];
        // SAFETY: room for the six it writes; see `load`.
        unsafe { f(o.as_mut_ptr()) };
        Some(Screen {
            state: o[0],
            wiping: o[1] != 0,
            menu: o[2] != 0,
            held: o[3] != 0,
            waiting: o[4] != 0,
            item: o[5],
        })
    }

    /// Which of PLAYPAL's palettes the last frame drawn is shown in (0 the plain one; the reds
    /// of a hit or the berserk, the gold of a pickup, the radiation suit's green). 0 without
    /// the call.
    pub fn palette(&self) -> usize {
        // SAFETY: no arguments, a plain value back; see `load`.
        self.palette_fn
            .map_or(0, |f| usize::try_from(unsafe { f() }).unwrap_or(0))
    }

    /// How wide the view's drawn, in degrees (Doom's own: 90). None without the call.
    pub fn fov(&self) -> Option<i32> {
        // SAFETY: no arguments, a plain value back; see `load`.
        self.fov_fns.map(|(_, get)| unsafe { get() })
    }

    /// The view's width set (60 to 120 degrees; only what's drawn); no effect without the call.
    pub fn set_fov(&self, degrees: i32) {
        if let Some((set, _)) = self.fov_fns {
            // SAFETY: a plain value into the game; see `load`.
            unsafe { set(degrees.clamp(60, 120)) };
        }
    }

    /// The loudness set (None: that one left as it is); no effect without the call.
    pub fn set_volume(&self, sfx: Option<i32>, music: Option<i32>, master: Option<i32>) {
        if let Some(f) = self.volume_fn {
            let v = |x: Option<i32>, top: i32| x.map_or(-1, |x| x.clamp(0, top));
            // SAFETY: plain values into the game; see `load`.
            unsafe { f(v(sfx, 15), v(music, 15), v(master, 100)) };
        }
    }

    /// Sound on or off (with the game's sound up: a watcher's); no effect without the call.
    pub fn sound(&self, on: bool) {
        if let Some(f) = self.sound_fn {
            // SAFETY: a plain value into the game; see `load`.
            unsafe { f(c_int::from(on)) };
        }
    }

    /// Spawn a thing of `kind` (its type number) on the floor at (x, y), facing `angle`;
    /// `ambush`: deaf. Its id, or None (no room, or no such call in the library).
    pub fn spawn(&self, kind: i32, x: f64, y: f64, angle: f64, ambush: bool) -> Option<i32> {
        let f = self.spawn_fn?;
        // SAFETY: plain values into the game; see `load`.
        let id = unsafe { f(kind, x, y, angle, c_int::from(ambush)) };
        (id >= 0).then_some(id)
    }

    /// Number things from 1 again (as a new process does); false if the library hasn't the call.
    pub fn reset_ids(&self) -> bool {
        let Some(f) = self.reset_ids_fn else {
            return false;
        };
        // SAFETY: no arguments; see `load`.
        unsafe { f() };
        true
    }

    /// The sounds the game's started since the last call, as she'd hear them (none in a library
    /// without the call): ten numbers each, as the engine's `evil_sound_t` has them.
    pub fn sounds(&self) -> Vec<[i32; 10]> {
        let Some(f) = self.sounds_fn else {
            return Vec::new();
        };
        const MAX: usize = 256;
        let mut raw = [0 as c_int; 10 * MAX];
        // SAFETY: room for MAX sounds of ten ints each, as the call is told; see `load`.
        let n = unsafe { f(raw.as_mut_ptr(), MAX as c_int) }.clamp(0, MAX as c_int) as usize;
        raw.as_chunks::<10>().0.iter().take(n).copied().collect()
    }

    /// The sounds a kind of thing makes, by number (0: none): seeing her (a missile: fired),
    /// attacking, in pain, dying (a missile: going off), wandering. None past the last kind, or
    /// in a library without the call.
    pub fn mobj_sounds(&self, kind: i32) -> Option<[i32; 5]> {
        let f = self.mobj_sounds_fn?;
        let mut out = [0 as c_int; 5];
        // SAFETY: room for the five ints the call writes; see `load`.
        (unsafe { f(kind, out.as_mut_ptr()) } != 0).then_some(out)
    }

    /// The game's sounds' names, by number (the first is none's, empty): asked of the game once
    /// a process, kept for good.
    pub fn sfx_names(&self) -> &'static [&'static str] {
        static NAMES: std::sync::OnceLock<Vec<&'static str>> = std::sync::OnceLock::new();
        NAMES.get_or_init(|| {
            let mut names: Vec<&'static str> = vec![""];
            let Some(f) = self.sfx_name_fn else {
                return names;
            };
            loop {
                let mut buf = [0 as c_char; 32];
                // SAFETY: a buffer of 32 bytes, as the call is told; it ends what it writes with a 0.
                if unsafe { f(names.len() as c_int, buf.as_mut_ptr(), 32) } == 0 {
                    break;
                }
                let text: Vec<u8> = buf
                    .iter()
                    .take_while(|&&c| c != 0)
                    .map(|&c| c as u8)
                    .collect();
                names.push(Box::leak(
                    String::from_utf8_lossy(&text).into_owned().into_boxed_str(),
                ));
            }
            names
        })
    }

    /// The hits on her since the last call (none in a library without the call).
    /// Her bullets and pellets so far, by the game's own count: fired, those that hit a thing
    /// that can be shot, those of them a barrel, those that hit nothing after one of the same
    /// tic had killed; and her shots (a tic's pellets), and those of them with no pellet on a
    /// thing; and the pellets fired with the trigger held since the shot before. For
    /// measuring; None in an older library.
    pub fn pellets(&self) -> Option<[i32; 7]> {
        let f = self.pellets_fn?;
        let mut raw = [0 as c_int; 7];
        // SAFETY: room for the seven ints it writes; see `load`.
        unsafe { f(raw.as_mut_ptr()) };
        Some(raw)
    }

    pub fn hits(&self) -> Vec<Hit> {
        let Some(f) = self.hits_fn else {
            return Vec::new();
        };
        const MAX: usize = 64;
        let mut raw = [0 as c_int; 8 * MAX];
        // SAFETY: room for MAX hits of eight ints each, as the call is told; see `load`.
        let n = unsafe { f(raw.as_mut_ptr(), MAX as c_int) }.clamp(0, MAX as c_int) as usize;
        raw.as_chunks::<8>()
            .0
            .iter()
            .take(n)
            .map(
                |&[health, armor, inflictor, source, own, cause, side, source_id]| Hit {
                    side: (side != 2).then_some(side),
                    source_id: (source_id > 0).then_some(source_id),
                    health,
                    armor,
                    inflictor: (inflictor >= 0).then_some(inflictor),
                    source: (source >= 0).then_some(source),
                    own: own != 0,
                    cause: match cause {
                        0 => HitCause::Thing,
                        1 => HitCause::Crusher,
                        2 => HitCause::Floor,
                        _ => HitCause::Other,
                    },
                },
            )
            .collect()
    }

    /// Take every pickup off the level: how many went (None: no such call in the library).
    pub fn clear_items(&self) -> Option<i32> {
        let f = self.clear_fn?;
        // SAFETY: no arguments; see `load`.
        Some(unsafe { f() })
    }

    /// The game saved into `slot` (its size in bytes), over what was there. None: the library
    /// hasn't the call, or there's no level to save.
    pub fn save(&self, slot: i32) -> Option<usize> {
        // SAFETY: a plain value into the game; see `load`.
        let n = unsafe { (self.save_fn?)(slot) };
        usize::try_from(n).ok()
    }

    /// The game put back as `slot` has it. False: nothing there, or no such call.
    pub fn restore(&self, slot: i32) -> bool {
        // SAFETY: a plain value into the game; see `load`.
        self.restore_fn.is_some_and(|f| unsafe { f(slot) } == 0)
    }

    /// The nearest monster alive that she has a line of sight to, by the game's own check: its
    /// id and where it is. None: none in sight (or no such call).
    pub fn nearest_seen(&self) -> Option<(i32, (f64, f64, f64))> {
        let mut at = [0.0f64; 3];
        // SAFETY: the game writes three numbers into the buffer it's given.
        let id = unsafe { (self.seen_fn?)(at.as_mut_ptr()) };
        (id >= 0).then_some((id, (at[0], at[1], at[2])))
    }

    /// The game saved in `slot`, as bytes another process's `frame_put` takes. None: nothing
    /// saved there, or no such call.
    pub fn frame_get(&self, slot: i32) -> Option<Vec<u8>> {
        let f = self.frame_get_fn?;
        // SAFETY: a null buffer asks the size only.
        let size = unsafe { f(slot, std::ptr::null_mut(), 0) };
        let mut out = vec![0u8; usize::try_from(size).ok()?];
        // SAFETY: the game writes at most `size` bytes into a buffer of that many.
        let n = unsafe { f(slot, out.as_mut_ptr(), size) };
        (n == size).then_some(out)
    }

    /// Bytes `frame_get` gave (here or in another process) into `slot`: `restore` then puts
    /// that game back. False: not taken, or no such call.
    pub fn frame_put(&self, slot: i32, bytes: &[u8]) -> bool {
        let (Some(f), Ok(len)) = (self.frame_put_fn, c_int::try_from(bytes.len())) else {
            return false;
        };
        // SAFETY: the game reads `len` bytes from a buffer of that many, and copies them.
        unsafe { f(slot, bytes.as_ptr(), len) == 0 }
    }

    /// A new game on the map, as `new_game`, begun at once and recorded as a demo from its
    /// first tic (the game's own recording: `evil_record`). False: the library hasn't the
    /// call, or one's being recorded already.
    pub fn record(&self, skill: i32, episode: i32, map: i32, no_monsters: bool) -> bool {
        let Some(f) = self.record_fn else {
            return false;
        };
        // SAFETY: plain values into the game; see `load`.
        unsafe { f(skill, episode, map, c_int::from(no_monsters)) == 0 }
    }

    /// The recording ended and written to `path` (.lmp; a file there isn't written over: the
    /// game numbers a new one). The tics recorded; None: nothing was being recorded.
    pub fn record_end(&self, path: &Path) -> Option<i32> {
        let f = self.record_end_fn?;
        let name = CString::new(path.to_string_lossy().as_bytes()).ok()?;
        // SAFETY: a nul-terminated string the call only reads; see `load`.
        let tics = unsafe { f(name.as_ptr()) };
        (tics >= 0).then_some(tics)
    }

    /// Games put back the quick way when they can be (as it starts), or the long way every time
    /// (DSDA's own load, the level set up again): for checking the one against the other.
    pub fn restore_quick(&self, on: bool) {
        if let Some(f) = self.quick_fn {
            // SAFETY: a plain value into the game; see `load`.
            unsafe { f(c_int::from(on)) };
        }
    }

    /// A slot's memory let go (all of them: -1).
    pub fn forget(&self, slot: i32) {
        if let Some(f) = self.forget_fn {
            // SAFETY: a plain value into the game; see `load`.
            unsafe { f(slot) };
        }
    }

    /// Give her a loadout (see `Loadout`); false if the library hasn't the call.
    pub fn give(&self, l: &Loadout) -> bool {
        let Some(f) = self.give_fn else { return false };
        // SAFETY: plain values into the game; see `load`.
        unsafe {
            f(
                l.weapons,
                l.clip,
                l.shell,
                l.cell,
                l.rocket,
                c_int::from(l.backpack),
                l.health,
                l.armor,
                l.armor_type,
            )
        };
        // (and the weapon she had up, if it's said and the library can: else the pistol the game
        // starts her with, till she changes it herself)
        if let (Some(ready), Some(w)) = (self.ready_fn, l.ready) {
            // SAFETY: a plain value into the game; see `load`.
            unsafe { ready(w) };
        }
        true
    }

    pub fn god(&self, on: bool) {
        // SAFETY: as above.
        unsafe { (self.god_fn)(c_int::from(on)) }
    }

    /// The random numbers from the next new game on: from `seed` (the same run every time,
    /// given the same commands), or from the clock as the game has them (None: a real run).
    pub fn seed(&self, seed: Option<u32>) {
        // SAFETY: as above.
        unsafe {
            (self.seed_fn)(
                c_int::from(seed.is_some()),
                c_ulong::from(seed.unwrap_or(0)),
            )
        }
    }

    /// One tic, with this command for the first player (and the others' as `stage` gave them).
    pub fn tic(&self, cmd: TicCmd) {
        let (forward, side, turn, buttons) = cmd.encoded();
        // SAFETY: as above.
        unsafe { (self.tic_fn)(forward, side, turn, buttons) }
    }

    /// The players in the games begun from now on (1 to 4; more than one: co-op).
    pub fn set_players(&self, n: usize) {
        // SAFETY: a plain value into the game; see `load`.
        unsafe { (self.coop.players)(n as c_int) }
    }

    /// The games begun from now on with more than one player: co-op (0), deathmatch (1),
    /// altdeath (2).
    pub fn set_mode(&self, deathmatch: i32) {
        // SAFETY: a plain value into the game; see `load`.
        unsafe { (self.coop.mode)(deathmatch) }
    }

    /// The frags so far: `[i][j]`, the times player i has killed player j (i == j: herself).
    pub fn frags(&self) -> [[i32; 4]; 4] {
        let mut out = [0 as c_int; 16];
        // SAFETY: the game writes sixteen ints.
        unsafe { (self.coop.frags)(out.as_mut_ptr()) };
        std::array::from_fn(|i| std::array::from_fn(|j| out[i * 4 + j]))
    }

    /// The player the calls about "the player" are about from now on (`player`, `status`,
    /// `sounds`, `hits`, `god`, `give`, ...): 0, the first, unless told.
    pub fn as_player(&self, i: usize) {
        // SAFETY: as above.
        unsafe { (self.coop.as_)(i as c_int) }
    }

    /// Another player's command for the next tic (1 to the players there are), before `tic`
    /// plays it with the first's.
    pub fn stage(&self, i: usize, cmd: TicCmd) {
        let (forward, side, turn, buttons) = cmd.encoded();
        // SAFETY: as above.
        unsafe { (self.coop.cmd)(i as c_int, forward, side, turn, buttons) }
    }

    /// Player `i`'s view drawn `between` the tic before and this one, their status bar with it:
    /// (width, height, pixels, the palette it's in). None: no such player, or nothing drawn.
    pub fn draw_as(&self, i: usize, between: f64) -> Option<(usize, usize, Vec<u8>, usize)> {
        let mut buf = self.draw_buffer.borrow_mut();
        buf.resize(MAX_RENDER.0 * MAX_RENDER.1, 0);
        let (out, max) = (buf.as_mut_ptr(), buf.len() as c_int);
        let mut palette: c_int = 0;
        // SAFETY: the game writes at most `max` bytes into the buffer, and one int to `palette`.
        let wh = unsafe { (self.coop.draw_as)(i as c_int, out, max, between, &mut palette) };
        if wh <= 0 {
            return None;
        }
        let (w, h) = ((wh >> 16) as usize, (wh & 0xFFFF) as usize);
        Some((
            w,
            h,
            buf[..w * h].to_vec(),
            usize::try_from(palette).unwrap_or(0),
        ))
    }

    /// Put the player at (x, y) facing `angle` (degrees), still, on the floor (for checking
    /// jumps in the game itself). False if something's in the way.
    pub fn warp(&self, x: f64, y: f64, angle: f64) -> bool {
        // SAFETY: plain values into the game; see `load`.
        unsafe { (self.warp_fn)(x, y, angle) != 0 }
    }

    /// Draw the frame as the game would and get it as palette indices, a row at a time:
    /// (width, height, pixels); None when drawing is off (-nodraw).
    pub fn draw(&self) -> Option<(usize, usize, Vec<u8>)> {
        self.draw_at(1.0)
    }

    /// The frame drawn `between` (0 to 1) the tic before and this one, 1 the tic as it is (a
    /// library without evil_draw_at: as it is).
    pub fn draw_at(&self, between: f64) -> Option<(usize, usize, Vec<u8>)> {
        let mut buf = self.draw_buffer.borrow_mut();
        buf.resize(MAX_RENDER.0 * MAX_RENDER.1, 0);
        let (out, max) = (buf.as_mut_ptr(), buf.len() as c_int);
        // SAFETY: the game writes at most `max` bytes into the buffer it's given.
        let wh = unsafe {
            match self.draw_at_fn {
                Some(f) => f(out, max, between),
                None => (self.draw_fn)(out, max),
            }
        };
        if wh <= 0 {
            return None;
        }
        let (w, h) = ((wh >> 16) as usize, (wh & 0xFFFF) as usize);
        Some((w, h, buf[..w * h].to_vec()))
    }

    /// The watcher's window opened for a picture `w` by `h`, as `spec` asks.
    pub fn window_open(
        &self,
        title: &str,
        w: usize,
        h: usize,
        spec: WindowSpec,
    ) -> Result<WindowInfo, String> {
        let f = self
            .window_fns
            .as_ref()
            .ok_or("this engine has no window of its own (rebuild it: tools/build-engine.sh)")?;
        let title = CString::new(title).map_err(|e| e.to_string())?;
        let mut out = [0 as c_int; 2];
        // SAFETY: a string the call only reads, and room for the two values it writes.
        let (ww, wh) = spec.size.unwrap_or((0, 0));
        let flags = c_int::from(spec.vsync) | (c_int::from(spec.fullscreen) << 1);
        let ok = unsafe {
            (f.open)(
                title.as_ptr(),
                w as c_int,
                h as c_int,
                ww as c_int,
                wh as c_int,
                flags,
                out.as_mut_ptr(),
            )
        };
        if ok == 0 {
            return Err("the window didn't open (see the game's log)".into());
        }
        Ok(WindowInfo {
            vsync: out[0] != 0,
            refresh: out[1],
        })
    }

    /// A picture shown in the window (0RGB, `w` by `h`): it waits for the screen's refresh
    /// where the window has vsync.
    pub fn window_show(&self, px: &[u32], w: usize, h: usize) {
        if let Some(f) = &self.window_fns
            && px.len() >= w * h
        {
            // SAFETY: the call reads `w * h` pixels, which `px` has.
            unsafe { (f.show)(px.as_ptr(), w as c_int, h as c_int) };
        }
    }

    /// What's happened at the window since the last call.
    pub fn window_events(&self) -> Vec<WindowEvent> {
        let Some(f) = &self.window_fns else {
            return Vec::new();
        };
        let mut out = [0 as c_int; 128];
        // SAFETY: room for 64 pairs, as many as it's told it may write.
        let n = unsafe { (f.events)(out.as_mut_ptr(), 64) }.clamp(0, 64) as usize;
        out[..2 * n]
            .chunks(2)
            .filter_map(|e| match e[0] {
                1 => Some(WindowEvent::Key(e[1])),
                2 => Some(WindowEvent::Wheel(e[1])),
                3 => Some(WindowEvent::Close),
                4 => Some(WindowEvent::PlayKey(e[1])),
                5 => Some(WindowEvent::PlayWheel(e[1])),
                6 => Some(WindowEvent::PlayClose),
                _ => None,
            })
            .collect()
    }

    pub fn window_title(&self, title: &str) {
        if let (Some(f), Ok(t)) = (&self.window_fns, CString::new(title)) {
            // SAFETY: a string the call only reads.
            unsafe { (f.title)(t.as_ptr()) };
        }
    }

    /// The window's icon (ARGB, `w` by `h`).
    pub fn window_icon(&self, px: &[u32], w: usize, h: usize) {
        if let Some(f) = self.window_icon_fn.filter(|_| px.len() >= w * h) {
            // SAFETY: the call reads `w * h` pixels, which `px` has, and keeps none of them.
            unsafe { f(px.as_ptr(), w as c_int, h as c_int) };
        }
    }

    /// The keyboard and mouse as a player at the window has them (`grab`: the mouse kept in
    /// the window, its motion relative, or let go; None: as it is). None: the library can't say;
    /// all let go while the window hasn't the keyboard.
    pub fn window_input(&self, grab: Option<bool>) -> Option<Input> {
        let f = self.window_input_fn?;
        let mut keys = vec![0u8; INPUT_KEYS];
        let mut mouse = [0 as c_int; 3];
        let grab = grab.map_or(-1, c_int::from);
        // SAFETY: room for INPUT_KEYS keys and 3 mouse numbers, as many as it's told it may
        // write.
        let focused = unsafe {
            f(
                keys.as_mut_ptr(),
                INPUT_KEYS as c_int,
                mouse.as_mut_ptr(),
                grab,
            )
        } != 0;
        Some(Input {
            focused,
            keys,
            mouse: (mouse[0], mouse[1]),
            buttons: mouse[2],
        })
    }

    /// A second window, for a person playing (`w` by `h` their view, the window `size`, 0 0 the
    /// view's): their keys and wheel come as `PlayKey`, `PlayWheel`, and their keyboard and mouse
    /// are read from it (`window_input`). False: none to be had.
    pub fn play_open(&self, title: &str, w: usize, h: usize, size: (usize, usize)) -> bool {
        let (Some(f), Ok(t)) = (self.play_open_fn, CString::new(title)) else {
            return false;
        };
        // SAFETY: a string the call only reads, and sizes.
        unsafe {
            f(
                t.as_ptr(),
                w as c_int,
                h as c_int,
                size.0 as c_int,
                size.1 as c_int,
            ) != 0
        }
    }

    /// The play window the whole screen it's on (the desktop's resolution, borderless), or a
    /// window again. False: not done (none open, or an older engine).
    pub fn play_fullscreen(&self, on: bool) -> bool {
        // SAFETY: an int in, an int out.
        self.play_fullscreen_fn
            .is_some_and(|f| unsafe { f(c_int::from(on)) } != 0)
    }

    /// A picture shown in the play window (0RGB, `w` by `h`).
    pub fn play_show(&self, px: &[u32], w: usize, h: usize) {
        if let Some(f) = self.play_show_fn.filter(|_| px.len() >= w * h) {
            // SAFETY: the call reads `w * h` pixels, which `px` has.
            unsafe { f(px.as_ptr(), w as c_int, h as c_int) };
        }
    }

    /// The game's sound heard as `player` hears it (0-based; None: the console player's).
    pub fn listen(&self, player: Option<usize>) {
        if let Some(f) = self.listen_fn {
            // SAFETY: a number; one that's no player is taken as none.
            unsafe { f(player.map_or(-1, |p| p as c_int)) };
        }
    }

    pub fn window_close(&self) {
        if let Some(f) = &self.window_fns {
            // SAFETY: no arguments; closing a window that isn't open does nothing.
            unsafe { (f.close)() };
        }
    }

    pub fn status(&self) -> Status {
        let mut s = Status::default();
        // SAFETY: the game fills the struct it's given.
        unsafe { (self.status_fn)(&mut s) };
        s
    }

    /// Every sector's (floor, ceiling) now.
    pub fn sectors(&self, out: &mut Vec<(f64, f64)>) {
        let mut flat = self.sector_buffer.borrow_mut();
        // SAFETY: the game writes at most `max` pairs into the buffer it's given.
        let mut n =
            unsafe { (self.sectors_fn)(flat.as_mut_ptr(), (flat.len() / 2) as c_int) } as usize;
        if 2 * n > flat.len() {
            flat.resize(2 * n, 0.0);
            // SAFETY: as above, with room for all.
            n = unsafe { (self.sectors_fn)(flat.as_mut_ptr(), n as c_int) } as usize;
        }
        out.clear();
        out.extend(
            flat[..2 * n]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&[floor, ceiling]| (floor, ceiling)),
        );
    }

    /// Every thing about now.
    pub fn things(&self, out: &mut Vec<Mobj>) {
        if out.len() < INITIAL_QUERY_CAPACITY {
            out.resize(INITIAL_QUERY_CAPACITY, Mobj::default());
        }
        loop {
            // SAFETY: the game writes at most `max` things into the buffer it's given.
            let n = unsafe { (self.mobjs_fn)(out.as_mut_ptr(), out.len() as c_int) } as usize;
            if n <= out.len() {
                out.truncate(n);
                return;
            }
            out.resize(n, Mobj::default());
        }
    }

    pub fn player(&self) -> PlayerState {
        // SAFETY: the struct is plain numbers: all zeros is a valid one.
        let mut p: PlayerState = unsafe { std::mem::zeroed() };
        // SAFETY: the game fills the struct it's given.
        unsafe { (self.player_fn)(&mut p) };
        p
    }
}

/// What to give her in an arena: weapons by weapontype bit (fist 0, pistol 1, shotgun 2,
/// chaingun 3, rocket launcher 4, plasma 5, BFG 6, chainsaw 7, super shotgun 8), ammo, the
/// backpack, health, armor (type 1 green, 2 blue).
#[derive(Clone, Debug)]
pub struct Loadout {
    pub weapons: i32,
    pub clip: i32,
    pub shell: i32,
    pub cell: i32,
    pub rocket: i32,
    pub backpack: bool,
    pub health: i32,
    pub armor: i32,
    pub armor_type: i32,
    /// the weapon in her hands (the game's numbering, as `weapons`' bits); None: as the game
    /// starts her
    pub ready: Option<i32>,
}

/// What hurt her, as the game has it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HitCause {
    /// a thing (a monster's attack, a missile, a barrel going up)
    Thing,
    /// a ceiling coming down on her
    Crusher,
    /// a floor that hurts
    Floor,
    /// the level otherwise (a death line, a telefrag)
    Other,
}

/// A hit on her: what it took and where it came from.
#[derive(Clone, Copy, Debug)]
pub struct Hit {
    pub health: i32,
    pub armor: i32,
    /// the thing type that hit her (a missile, a barrel, the monster itself for a bullet or a bite)
    pub inflictor: Option<i32>,
    /// whose it was (the monster that fired it, whoever set the barrel off)
    pub source: Option<i32>,
    /// her own (a rocket of hers too close, a barrel she shot)
    pub own: bool,
    pub cause: HitCause,
    /// where the status bar's face looks for it: -1 her left, 0 straight at it (within 45
    /// degrees of her facing), 1 her right (behind is one side or the other); None: no one's
    pub side: Option<i32>,
    /// whose it was, by its id: for measuring a run (was what hit her something she knew
    /// of?), never hers to know
    pub source_id: Option<i32>,
}

impl Hit {
    /// Where it came from, for the log and the tallies: "ShotgunGuy", "Cyberdemon's Rocket",
    /// "her own Rocket", "a barrel set off by her", "a crusher", "the floor".
    pub fn from(&self) -> String {
        let name = |k: i32| type_name(k).map_or_else(|| format!("thing type {k}"), str::to_string);
        match self.cause {
            HitCause::Crusher => return "a crusher".into(),
            HitCause::Floor => return "the floor".into(),
            HitCause::Other => return "the level".into(),
            HitCause::Thing => {}
        }
        let barrel = type_of("ExplosiveBarrel");
        match (self.inflictor, self.source) {
            (Some(i), s) if Some(i) == barrel => match s {
                _ if self.own => "a barrel set off by her".into(),
                Some(s) if Some(s) != barrel => format!("a barrel set off by {}", name(s)),
                _ => "a barrel".into(),
            },
            (Some(i), _) if self.own => format!("her own {}", name(i)),
            (Some(i), Some(s)) if i != s => format!("{}'s {}", name(s), name(i)),
            (Some(i), _) => name(i),
            (None, Some(s)) => name(s),
            (None, None) => "something".into(),
        }
    }
}

/// The type number of a thing Evil knows by `name` (`type_name` backwards).
pub fn type_of(name: &str) -> Option<i32> {
    (0..200).find(|&k| type_name(k) == Some(name))
}

/// The name Evil knows a thing type by (ZDoom's class names, as ViZDoom gave them), for the
/// types Doom and Doom II have (DSDA-Doom keeps vanilla's numbering); None for decorations
/// and the like.
pub fn type_name(kind: i32) -> Option<&'static str> {
    Some(match kind {
        0 => "DoomPlayer",
        1 => "Zombieman",
        2 => "ShotgunGuy",
        3 => "Archvile",
        4 => "ArchvileFire",
        5 => "Revenant",
        6 => "RevenantTracer",
        8 => "Fatso",
        9 => "FatShot",
        10 => "ChaingunGuy",
        11 => "DoomImp",
        12 => "Demon",
        13 => "Spectre",
        14 => "Cacodemon",
        15 => "BaronOfHell",
        16 => "BaronBall",
        17 => "HellKnight",
        18 => "LostSoul",
        19 => "SpiderMastermind",
        20 => "Arachnotron",
        21 => "Cyberdemon",
        22 => "PainElemental",
        23 => "WolfensteinSS",
        24 => "CommanderKeen",
        25 => "BossBrain",
        26 => "BossEye",
        27 => "BossTarget",
        28 => "SpawnShot",
        30 => "ExplosiveBarrel",
        31 => "DoomImpBall",
        32 => "CacodemonBall",
        33 => "Rocket",
        34 => "PlasmaBall",
        35 => "BFGBall",
        36 => "ArachnotronPlasma",
        43 => "GreenArmor",
        44 => "BlueArmor",
        45 => "HealthBonus",
        46 => "ArmorBonus",
        47 => "BlueCard",
        48 => "RedCard",
        49 => "YellowCard",
        50 => "YellowSkull",
        51 => "RedSkull",
        52 => "BlueSkull",
        53 => "Stimpack",
        54 => "Medikit",
        55 => "Soulsphere",
        56 => "InvulnerabilitySphere",
        57 => "Berserk",
        58 => "BlurSphere",
        59 => "RadSuit",
        60 => "Allmap",
        61 => "Infrared",
        62 => "Megasphere",
        63 => "Clip",
        64 => "ClipBox",
        65 => "RocketAmmo",
        66 => "RocketBox",
        67 => "Cell",
        68 => "CellPack",
        69 => "Shell",
        70 => "ShellBox",
        71 => "Backpack",
        // (solid decorations, for arenas: in the way of her and of what she shoots low, 16 high
        // to a missile as all things of theirs are; MT_MISC32, MT_MISC34, MT_MISC48)
        82 => "TallGreenColumn",
        84 => "TallRedColumn",
        98 => "TechPillar",
        72 => "BFG9000",
        73 => "Chaingun",
        74 => "Chainsaw",
        75 => "RocketLauncher",
        76 => "PlasmaRifle",
        77 => "Shotgun",
        78 => "SuperShotgun",
        _ => return None,
    })
}

/// The weapon slot (1-7) a weapontype_t is in.
pub fn weapon_slot(weapon: i32) -> i32 {
    match weapon {
        0 | 7 => 1, // fist, chainsaw
        1 => 2,
        2 | 8 => 3, // shotgun, super shotgun
        3 => 4,
        4 => 5,
        5 => 6,
        6 => 7,
        _ => 0,
    }
}

/// The library, its own libraries looked for in `dll_dirs` too.
#[cfg(windows)]
fn open_library(lib: &Path, dll_dirs: &[&Path]) -> Result<Library, libloading::Error> {
    use std::os::windows::ffi::OsStrExt;
    /// LoadLibraryExW: the application's folder, System32 and the folders added.
    const LOAD_LIBRARY_SEARCH_DEFAULT_DIRS: u32 = 0x0000_1000;
    /// ...and the library's own folder.
    const LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR: u32 = 0x0000_0100;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AddDllDirectory(new_directory: *const u16) -> *mut std::ffi::c_void;
    }
    for dir in dll_dirs {
        let wide: Vec<u16> = dir
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: a nul-terminated wide string that outlives the call.
        unsafe { AddDllDirectory(wide.as_ptr()) };
    }
    // SAFETY: the library is dsda/evil_api.c built with DSDA-Doom; the functions taken from it
    // have exactly the C signatures they're given here.
    let lib = unsafe {
        libloading::os::windows::Library::load_with_flags(
            lib,
            LOAD_LIBRARY_SEARCH_DEFAULT_DIRS | LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
        )
    }?;
    Ok(lib.into())
}

/// The library (its own libraries where the system's loader looks).
#[cfg(not(windows))]
fn open_library(lib: &Path, _dll_dirs: &[&Path]) -> Result<Library, libloading::Error> {
    // SAFETY: as above.
    unsafe { Library::new(lib) }
}
