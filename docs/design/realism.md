# Realism: where she still goes by the level's truth

> **Status:** in progress. The survey and its work list; the table records what each change scored.

A survey (2026-11-09) of every place Evil decides by something a player at the screen couldn't
know. The rule (the maintainer's, 2026-11-09): the fight goes by what she has seen, heard and learned,
as the exploring does. Each item below is to be made realistic one at a time, after the
restructuring, and scored; a very large drop means look for a bug in the change first.

## How far the survey went

- **Read in full:** every direct read of the game's live state and of the map in the fight and
  the player (`tactical/`).
- **Read at each use:** the same reads in the follower (`motor/follower*`), the explorer and
  the knowledge model (`knowledge/`), by search for each source of truth.
- **Not audited:** the knowledge filter itself (`navigator/view*`: what a `View` lets through),
  the navigator's analysis, the secret-wall rubric, and the directed mode (`control/`), which
  lists things for whoever is ordering her about.
- **By design, left alone:** the planner underneath is omniscient and knowledge filters it
  (CLAUDE.md); what monsters and guns do (`bestiary`) is a player's knowledge of the game; the
  Icon of Sin's brain (the maintainer's: she may know of it); the kill, item and secret totals (the
  automap's).

## The two ways truth gets in

1. **The observation** (`motor::Observation`), handed whole to every layer each tic: every thing
   in the level (`things`), every sector's floor and ceiling as they are now (`heights`), every
   barrel (`barrels`). Whoever reads it sees through walls unless it filters for itself. The
   fight filters monsters into `visible` and barrels into `barrels_seen`, and then reads the
   unfiltered lists as well.
2. **The map** (`Navigator`): damage values, what every line does, the geometry of places she
   hasn't been. The explorer reads it through `View` and `Knowledge`; the fight and the follower
   read some of it straight.

The first is best closed in one place: a **percept** made once a tic from the observation and
what she knows (the things in sight, and where she last saw the rest; the heights of sectors in
view, and as last seen for the rest; what she heard), given to the fight and the follower instead
of the observation. Then only the map is left to leak, use by use.

## What she can't hear yet

The realistic stand-in for several items is hearing, and she has little: she hears floors and
ceilings start and stop (worked out from heights changing within range,
`knowledge/model/perception.rs`), and reckons who hears her own shots (`tactical/sound.rs`).
She doesn't hear monsters: waking, attacking, in pain, dying, or a missile fired. Doom plays all
of those within 1200 units with no walls in the way of sound. Two ways to give her them: work
them out from things' states changing within 1200 (no engine change; the same trick as the
floors), or have the engine patch report the sounds it starts (exactly what a player hears; an
engine rebuild). To decide when the first item needing it comes up; the second is the truer.

## The observation's leaks

| # | What she knows that she shouldn't | Where | Realistic instead | Cost (a guess) |
|---|---|---|---|---|
| O1 | **Missiles anywhere**: the dodge looks at every missile in the level heading her way, behind her or through a wall | `combat/movement.rs` `incoming` | those in sight (in view, or near: a rocket's hiss is heard); one from behind is a hit | small to medium |
| O2 | **Monsters out of sight, as they are now** (`alive`: every monster, each tic): a seen monster's death out of sight (the kill counted, its hunt dropped); a sniper out of sight firing or not (`hold_at_edge`: the comment says heard, the code reads its state); the monster just lost sight of (its live state behind the last-seen place) | `combat.rs` `observe`, `remaining`, `lost_sight`; `player.rs` `hold_at_edge`, `gone` | last seen only; a death heard (or the corpse seen); firing heard | medium: hunts for the dead, steps into a burst |
| O3 | **Any monster close by, seen or not**: a rocket's lane ("seen yet or not"), a jump's "body ahead", who was close when she was hit (the death's cause) | `combat/aiming.rs` rocket lane; `motor/follower/jumping.rs`; `player.rs` `plight_now` | what's in sight (and what's touching her: felt) | small |
| O4 | **Exact health of monsters**: the melee give-up's "has it been hurt", alive-or-not checks, damage dealt | `combat/tree.rs` `melee`; `combat.rs` `observe` | her own reckoning (`put_in` already keeps what she's put into each), flinches and deaths seen | small |
| O5 | **Whom a monster is after** (`after_her`, the game's own target): what's fighting her and what's fighting each other, a sniper's ground she can cross | `combat.rs` `engaged`, `watch_infighting`; `combat/tree.rs`; `player.rs` | which way it faces, moves and shoots (the infighting watch already goes half by that) | small to medium |
| O6 | **Every sector's floor and ceiling, now**: crushers found anywhere in the level as they move; the fight's sight lines and footing past what she can see; a retreat's route (doors and lifts as they are, in view or not); the follower's timing of lifts, doors and jumps; the reach of her own shots' noise | `combat.rs` `observe` (crushers), `heights`; `player.rs` cover and post routes; `motor/follower*` (some 45 reads); `tactical/sound.rs` | in view: as they are; else as last seen (`Knowledge::seen_heights`, what the explorer plans on), with a mover heard | unknown, likely the largest: a lift or door out of view misjudged |
| O7 | **Barrels anywhere**: chains reckoned, lanes and ways kept clear with every barrel in the level, though `barrels_seen` is kept | `combat/aiming.rs` (5), `combat/steering.rs`, `combat.rs` `size_up`; `motor/follower/walking.rs`, `barrels.rs` | `barrels_seen` | small |
| O8 | **Items in places she's seen, as they are now**: an item counts as known when its spot is known, so what a monster drops dying out of her sight is known at once, wherever she is | `player.rs` `supplies`, `errands`; `knowledge/explorer/objectives.rs`, `selection.rs`; `knowledge/completion.rs` | items she's seen lying there (a list kept as she looks, as monsters are) | small |

## The map's leaks

| # | What she knows that she shouldn't | Where | Realistic instead | Cost (a guess) |
|---|---|---|---|---|
| M1 | **Which floors hurt, in the fight**: the map's damage values | `combat/movement.rs` `hurts` | **done 2026-11-09**: what she takes to hurt (felt, else by its look; none under a suit) | being scored |
| M2 | **Which floors hurt, elsewhere**: a jump's landing and footing, "burning" while stuck or waiting at a door, where to shoot a barrel from, the wading clock; with no deaths (not mortal) she learns a floor from the map | `motor/follower/jumping.rs` (5), `walking.rs`, `interactions.rs`, `barrels.rs`; `knowledge/explorer.rs`; `knowledge/model/perception.rs` | `Knowledge::damaging` | small |
| M3 | **How much a floor hurts** before she's felt it: the map's 5, 10 or 20 a hit, in a way's cost | `knowledge/model/perception.rs` (`said`) | what a floor of that look has done to her, the worst till she's felt one (the rule already used where the map says nothing) | small to medium: ways refused or taken wrongly at first |
| M4 | **What a line will do, unlearned**: floors a walked-over line lowers into something that hurts; which sectors only doors move, which are lifts | `combat.rs` `new` (`sinks_into_harm`, `doors`, `lifts`); `motor/follower/walking.rs` | what she's learned lines do (`Knowledge::learned`), a door by its look | small |
| M5 | **Ground she hasn't seen, in the fight's moves**: the way round a corner by the mesh, room to run, a dodge's landing, are over the whole map; only cover and posts keep to what she knows | `combat/sight.rs` `hidden_way`; `combat/movement.rs` `clear_run`, `fits`; `combat/steering.rs` | the polys she's seen (`Knowledge::known_polys`) | small: a fight is mostly where she can see |
| M6 | **Where her shots are heard**: the noise spread through the whole map, sound-blocking lines and all; only the sleepers she's seen are counted | `tactical/sound.rs` | spread over the sectors she knows | small |

## Suggested order

Smallest and safest first, the one with the unknown cost split up and last:

1. M1, the fight's hurting floors (done; its score is the first number).
2. The percept for monsters and missiles: O2, O3, O1. This needs the hearing decided.
3. O7 and O8: barrels and items she's seen.
4. O4 and O5: health and targets by what she sees them do.
5. M2, M3, M4: the map's damage and lines' effects outside the fight.
6. M5, M6: unseen ground and her own noise.
7. O6, a piece at a time, each scored: crushers seen or heard only; the fight's footing and
   sight lines; a retreat's route; the follower.

Each is one commit with its score before and after (two measurements a build where the change
is small: the score's noise is about 0.008 a set).

## Results

Each change scored on the same 1088 runs as the build before it (`score --like`), run for run:
the mean difference in score, its standard error, and how many runs changed at all. The score
before any of them: 0.445.

| Change | Score after | Run for run | Runs the same / better / worse | Moved most |
|---|---|---|---|---|
| M1 the fight's hurting floors by what she knows | 0.445 | (not paired: 0.448 before, seeds of its own) | | |
| O7 only the barrels she's seen | 0.451 | +0.0057 ± 0.0044 | 837 / 66 / 42 | E1M8 UV -0.28, E1M4 UV -0.22, E1M5 UV +0.20 |
| O8 only the things lying about that she's seen | 0.448 | -0.0034 ± 0.0048 | 807 / 96 / 99 | E2M7 HMP -0.34, MAP06 HMP +0.21, E3M2 UV -0.20 |
| O1 only the missiles she's noticed | 0.435 | -0.0130 ± 0.0085 | 259 / 243 / 269 | E4M5 UV -0.37, E3M5 UV -0.34, MAP14 HMP -0.27, E3M9 HMP +0.25 |
| O2, O3 monsters out of sight as she last saw them; deaths seen or heard; one not where she left it is lost | 0.439 | +0.0047 ± 0.0071 | 439 / 196 / 198 | MAP05 HMP +0.32, E2M7 UV +0.30, MAP32 HMP -0.23 |
| O4 a monster's health her reckoning | 0.439 | +0.0000 | 1088 / 0 / 0 | none: no rule went by the number itself, only by its going down in her sight |
| O5 whom a monster's after by which way it's turned | 0.436 | -0.0028 ± 0.0071 | 459 / 198 / 201 | E3M5 UV +0.28, MAP18 HMP -0.22, MAP25 HMP +0.21 |
| The engine reporting its sounds (nothing reading them) | 0.436 | +0.0000 | 1088 / 0 / 0 | none: the patch changes nothing in the game |
| Hearing 1: a death by its cry, firing by an attack heard (the game's sounds) | 0.432 | -0.0049 ± 0.007 | see the commit | E3M4 HMP +0.24, E4M8 HMP -0.22, MAP10 HMP +0.22 |
| Hearing 2: turning to look at a sound, a hit, a bump (the shortcuts still in) | 0.426 | -0.0051 ± 0.0096 | 161 runs the same to the tic, 288 better, 288 worse | E2M8 UV +0.50, E1M5 UV -0.34, E2M1 UV -0.31 |
| The reveal when hurt taken out (a hit gives a side to look) | 0.429 | +0.0029 ± 0.0066 | 491 / 198 / 180 | E2M8 UV -0.25, MAP10 HMP +0.23, E3M6 UV +0.22 |
| Near taken out for missiles (noticed only in her view) | 0.431 | +0.0019 ± 0.0084 | 345 / 237 / 241 | E4M3 HMP -0.49, E1M5 UV -0.44, MAP11 HMP +0.25 |
| Near taken out for monsters (seen only in her view) | 0.375 | -0.0566 ± 0.0104 | 50 / 292 / 414 | very large: traced, see below |
| ...with the looking's two faults fixed | 0.382 | -0.0497 ± 0.0106 against before near came out | 32 / 299 / 411 | E1M7 UV -0.44, E3M2 HMP -0.43, E2M2 UV -0.38 |
| Memory: monsters seen lately kept in mind, counted 1.5 times | 0.370 | -0.0112 ± 0.0099 (-0.0609 ± 0.0102 against before near came out) | 27 / 374 / 377 | E2M8 HMP -0.62, E3M6 HMP -0.51, E1M1 UV -0.42 |
| A hit from the side turned to with missiles in the air and before a monster lost from sight (the maintainer's watching of E1M6) | 0.390 | +0.0201 ± 0.0066 | 558 / 192 / 130 | exits 290 to 318; health lost to close attackers out of view 31.3 a run to 28.1 |
| No stopping to look at a noise on a floor that hurts (the maintainer's watching of E1M5) | 0.386 | -0.0037 ± 0.0021 | 1006 / 16 / 23 | 82 runs touched; kept as the sounder rule, though it scores a shade under |
| A monster's footsteps not taken for attacks (work list A1) | 0.383 | -0.0032 ± 0.0028 | 935 / 35 / 48 | a correction; nothing's done with a footstep yet |
| One hand turns her: no faster than 18 degrees a tic, its rate changed by at most 10 a tic (the maintainer's: a jitter tracking an enemy near cover) | 0.399 | +0.0164 ± 0.0101 | 19 / 381 / 347 | jitters 0.29 a game minute to 0.16; at 6 a tic: 0.08, score -0.0105 ± 0.0101 |
| Instinct: a monster known where it is for half a second after something comes between (the maintainer's allowance; work list C1) | 0.398 | -0.0019 ± 0.0100 | 27 / 332 / 368 | nothing either way; a full second: +0.0021 ± 0.0100. Kept at half a second |
| The fight's movement keeps off ground she's never been on (work list B1; the maintainer's watching of E3M3) | 0.397 | -0.0012 ± 0.0100 | 18 / 357 / 365 | health lost to close attackers out of view 5.37 a game minute to 3.51, all health lost 27.4 to 23.8; she dies as often (724 to 723) but later (179 s to 221 s) |
| Armor valued by what it adds to how much she can take, by the game's replacement rule (the maintainer's; work list D5) | 0.396 | -0.0006 ± 0.0018 | 1032 / 10 / 13 | 56 runs touched: the valuation wasn't what kept her from MAP02's megaarmor (see the next line) |
| Something badly needed ranks with keyed doors, not after them (MAP02's megaarmor left for a red door across the level) | 0.400 | +0.0036 ± 0.0078 | 301 / 236 / 231 | HMP +0.020, UV -0.013; E1M9 HMP +0.39, E2M2 UV -0.31 |
| The fall back from monsters woken on ground she's never been on (the maintainer's), 256 units and a 6 s wait: off by default | | -0.0011 ± 0.0091 | 183 / 272 / 306 | all health lost 23.9 a game minute to 22.5; a matter of how it plays |

O8's first score was -0.0157 ± 0.0077 with 664 runs changed and MAP03 down 0.4 on both skills.
Traced: not the rule. Things were noticed from her view as it was the tic before (the explorer's
eyes took the tic in after the percept was made), so everything about items came a tic late, and
a tic's shift early in a run plays the rest of it differently. An instrumented build found the
rule itself differing from the old one 15 times in 48 runs, each a drop from a monster dying out
of view. Her eyes now take the tic in first (`Explorer::sense`, on the game as it is), and the
traced MAP03 run is line for line as it was before the change. The lesson for the rest: a
change that moves most runs when its rule should touch few has a timing shift in it; look at
the count of runs the same before the score.

O1 changed 829 runs, which looked like O8's timing shift again; it isn't. Traced on E4M5 UV
(an exit before, a death now): the first difference is at tic 118, a cacodemon's ball "due in 34
tics, 10 off" dodged before, from a cacodemon she had never seen and with no line of sight to the
ball; now it isn't noticed. Missiles from what she can't see are common, so the rule touches
most fights: this cost is the rule's own.

## Hearing and feeling: bearings, then the shortcuts out (the plan, 2026-11-09)

Found after the survey (the maintainer's questions): three shortcuts stand in for senses she didn't
have. Hurt, she noticed everything in line of sight all round for two seconds. A monster or a
missile within 384 units with nothing between counted as seen whichever way she faced ("near":
written as "heard", but Doom has no sound of a missile in flight, and a monster standing still
makes none). And that near rule was what kept her from backing into a monster: with it gone, one
behind her isn't known, and she'd push against it till the stuck rule turned her another way,
never knowing what it was.

What a player has instead, each a direction to look and no more:

1. A sound from something not in view (a launch, a cry on seeing her, an attack): its side by
   the balance between her ears, front or back unknown, so the way she isn't already looking.
2. A hit: the status bar's face looks left, right or straight at what hit her (the engine's hit
   record gets that: the push of a small hit is no bigger than her own stride).
3. A bump: stopped while pushing where the map she knows has no wall: something's there, the
   way she was pushing.

Not a wandering monster's growls (146 of an imp's in three runs: she'd never stop turning).

One behaviour for all three: turn to it, and see what her eyes then show. Then the shortcuts
out, one at a time, each scored: the reveal when hurt; near for missiles; near for monsters
(the dearest, likely: it's how she knows of anything close behind her).

Near taken out for monsters was the very large drop (0.431 to 0.375). Traced on MAP07 HMP: two
faults in the looking (a look started again by each new sound, its ways reckoned from mid-turn,
so never finished; a hit's side looked to 90 degrees and not on round behind), fixed, for 0.007
of it back. The rest is what near had been besides: her memory. Everything she reckons in a
fight came from what's in her view now, and a second after; a monster she saw two seconds ago
and turned from was gone from the threat, from outmatched and surrounded, from the ways her
steering keeps clear of. Next: monsters seen lately kept in mind where she last saw them (the
maintainer's: and counted for more than one in sight; one you know is round you and can't place is
the bigger threat).

Memory didn't bring it back: -0.011 ± 0.010 on its own (about nothing), -0.061 in all against
before near came out. So the guess that near's cost was her memory isn't borne out, as built.
E1M1 UV (-0.42) traced: not memory. A shotgun guy 1600 off through a gap, in her line of sight
on one tic and out of it the next as her legs moved her a unit either way: "shooting on the
way" (the route's legs) and "lost sight: keeping at it" (the fight's) by turns for a thousand
tics, 44 rounds spent for 5 damage, then out of ammo for the rest of the level. One of the
loops of the decision log's step 5 (a decision undoing its own condition), there before; with
nearly every run played differently now (27 of 1088 the same), which runs meet it is chance.
What near's 0.05 is made of isn't known yet.

## What near's 0.05 is made of (measured, 2026-11-09)

Two sets on the same build and seeds, each run counting what hurt her and what she knew of it
(`STATS`, `score`'s FILE.stats.jsonl): as she is, and with `senses.see_near` set back to 384.
Score 0.370 against 0.421 (-0.0505 ± 0.0099); exits 290 against 346 of 1088.

Health lost a run, by what she knew of what hit her:

| | near on | now |
|---|---|---|
| in view | 101.6 | 83.0 |
| not in view, within 384, to a side (by the face) | 0.3 | 31.3 |
| not in view, anything else | 7.6 | 8.3 |
| the floor, barrels, her own, crushers | 29.4 | 26.2 |
| all | 139.0 | 148.8 |

The whole of it is one line: close attackers out of her view, 31 health a run that was none.
Of the 31: 17 from monsters she'd never seen, 8.5 from ones seen but out of mind, 6 from ones
remembered; bullets 12.8, claws 10.3, missiles 8.2; the same on both skills. She's alerted by a
hit from the side 2.1 times a run. Nothing else moved much: ammo and damage dealt fall with the
shorter runs.

So: monsters come up beside and behind her that she never looks at. A player looks about, and
hears one that's close: a wandering monster's noise was left out of what turns her (there's
always one somewhere), but a loud one is a close one. `senses.heed_active_volume` and
`senses.heed_volume` are the loudness a sound needs to turn her, to be tried by tuning file.

## Watched runs: the maintainer's verdicts (2026-11-10)

The maintainer watching the runs that die from close attackers out of view (the list above), one at a
time. To act on once the watching's done, not before.

- **MAP04 HMP, seed 180954446** (dies at 48 s). The first corridor: a room full of shotgun guys
  behind a "window" that goes up and down, so they come in and out of sight over and over (and
  it makes noise). Dangerous in itself. The maintainer's idea: a little **instinct**: she goes on
  knowing where an enemy is, as it is, till it's been truly out of sight for about half a second
  (17 tics or so). "It's cheating a little bit but our goal is good streaming content."
- **E1M1 UV, seed 1861030831** (dies at 50 s). Ran into a room and let herself be flanked on
  two sides by two shotgun guys. She shouldn't have gone forward to where she was more exposed:
  she should have fought from the corridor behind the door, which she knew was safe. And she
  made it worse by running on into ground she hadn't explored, waking more shotgun guys.
- **MAP11 HMP, seed 1461101707** (dies at 37 s). She starts shooting at lost souls far off that
  are harmless, behind bars she can see, and lets a cacodemon and a chaingunner come up on her.
  A level with a very tricky start ("it's right there in the name"): the best play is to get out
  of the wide open exposed place with enemies all round, and fight her way into one of the side
  rooms, where she at least has a wall at her back.
- **E2M3 UV, seed 574408264** (dies at 55 s). She chose to fight a baron with a pistol rather
  than try the risky but necessary run past it. A demon helped trap her too, but it was mostly in
  view (the maintainer's, pretty sure).
- **E3M3 HMP, seed 2075529707** (dies at 62 s). She kept backing up to dodge or keep off
  enemies, waking more of them in the rooms behind her, which then came up behind and hit her.
  She needs a strong pull to stand her ground and fight closer to the enemies, and to dodge
  missiles sideways, so as not to go into ground she hasn't explored while fighting.
- **MAP07 HMP, seed 1033029263** (dies at 80 s). A map of its own kind, but it shows weaknesses.
  First: picking up the blur sphere makes the map harder: it makes the missiles aimed at her
  more random. A rule not to pick one up with mancubi or arachnotrons about might be good.
  Second: pressing a switch while fighting needs work. Her dodging takes her further from the
  switch she's going for (and should press: it gives her the better weapons); after dodging
  there are switches nearer that might be easier, but the objective isn't changed from the one
  she first chose. So the mancubi get killed, which lets all the arachnotrons out, with her
  still on the super shotgun: no megasphere, rocket launcher, plasma rifle or chaingun.
- **E3M6 HMP, seed 1858596759** (dies at 104 s). Just unfortunate. A trap with an
  invulnerability sphere you all but land on: she jumped over it, the monsters swarmed her, and
  she died before getting to it. The monsters were all low-level ones, just spawned all round
  her.
- **Seen across the runs, on how she fights** (the maintainer's, with E3M6): breaking line of sight
  behind a doorway, stepping left and right, she goes very far to each side, much further than
  it takes. Tighten it to only as far as needed: again so as not to wake more enemies.
- **E1M6 UV, seed 499438419** (dies at 124 s). Strange: it looks as if something goes wrong.
  At about 90 s she waits in front of a lift, trying to pick up a medikit and failing; then,
  giving up, she backs into a shotgun guy and never turns round, even hit point blank several
  times. The maintainer's: deserves a careful trace.
  Traced. Two things. (1) The medikit is on a lift she'd sent off herself, crossing its line as
  she backed away from a spectre; she then waited 20 s "at the mover" for a lift that doesn't
  come back by itself, and only afterwards tried its switch. A wait for a lift that has no
  reason to come: to fix with the follower's waits. (2) The shotgun guy: 43 units off at her
  side, three blasts, never looked at. A hit from the side was only turned to with a target in
  sight and no missile in the air: here imps' fireballs were flying (so not then), and with
  the imp gone from sight "lost sight: keeping at it" came before the look (so not then
  either). Fixed: a hit's turned to with missiles in the air (a dodge is her legs', her eyes
  are free) and before a monster she's lost sight of.
- **MAP02 HMP, seed 756527427** (dies at 126 s). There was a megaarmor she saw and didn't pick
  up: she went into a teleporter instead. It would have helped a lot.
- **E3M2 UV, seed 82960982** (dies at 151 s). Did well till she set off a trap; then, rather
  than run back to where it was fairly safe, she ran forwards, opening up still more monsters,
  and that was that.
- **E1M5 HMP, seed 595929723** (died at 185 s; with the hit-from-the-side fix she gets out).
  Fine now. Some needless damage on the nukage in the middle: her movement interrupted by a
  noise, it seemed.
- **E2M8 HMP, seed 1243369520** (dies at 191 s). "A comedy of errors." She fails to pick up the
  rocket launcher for a long while, and by the time she has it she's no bullets left for the
  lost souls. Then she fixes on looking at a wall in one of the rooms with rockets, with the
  cyberdemon stuck in that same room; the objective's never changed (as with MAP07's switch),
  so she ends up squeezing into the room with it, "and that goes about as well as you'd
  expect".
- **The maintainer's, on monsters heard walking**: the cyberdemon's steps are a sound of their own,
  constant, heard all the time. Worth having in the logic for any enemy with a walking sound
  like that (see the engine): she should have a much better sense of where it is, and hunt it
  more proactively than she does.

## The work list from the watching (2026-11-10)

Twelve runs watched by the maintainer; their verdicts above. Grouped, in the order to do them. Each
is its own change, scored against the build before on the same runs.

**A. Things that are broken** (concrete, cheap)
1. A monster's walking sounds (the cyberdemon's hoof and metal, the spider's metal, the
   arachnotron's steps: played by the chase itself) are taken for attacks: she turns to them as
   to an attack and takes the monster to be firing.
2. An objective isn't thought again after the fight has moved her (MAP07's switch with nearer
   ones by her; E2M8's wall in the cyberdemon's room).
3. Waiting for a lift that has no reason to come back (E1M6: 20 s at one she'd sent off).
4. A monster on the edge of a line of sight, in and out of it each tic: her legs passed to and
   fro, a pistol fired at 1600 units (E1M1: 44 rounds for 5 damage).
5. Whether "in view" is too strict at the edge (E2M3's demon, "mostly in view", counted unseen).

**B. Where she fights** (four of the twelve: E1M1, MAP11, E3M3, E3M2)
1. The fight's own movement keeps to ground she's been on or seen: a dodge sideways, not back
   through a door into rooms she's never been in.
2. When it turns against her (a trap sprung, flanked, outmatched): back the way she came, to
   ground she knows, and make them come to her through the door.
3. In the open with enemies round her: to a wall at her back, a side room.
4. Stepping out of sight at a doorway: only as far as it takes.

**C. What she knows**
1. Instinct (the maintainer's allowance): an enemy is known where it is till it's been truly out of
   sight about half a second.
2. A monster heard walking is kept track of by its steps (side and loudness each step), and
   hunted on her terms.

**D. What to fight and what to take**
1. Not shooting what can't get at her (lost souls behind bars) with real threats coming up.
2. Outmatched with nothing but a pistol against a baron: the run past, not the fight (to trace:
   was she judged outmatched?).
3. An invulnerability sphere when the crowd as a whole is too much, not only when one monster
   is.
4. No blur sphere with missile-throwers about (it spoils their aim, and so her dodging).
5. Armor in reach before a one-way step (MAP02's megaarmor left for a teleporter: to trace).
6. The rocket launcher left a long while (E2M8: to trace).
7. Small pickups across a floor that hurts, and fighting on one (E1M5).

## The work list, worked through (the maintainer away, 2026-11-10)

Each line: the change, its score run for run against the build before on the same 1088 runs
(mean difference ± its standard error; runs the same / better / worse), and the score after.

- **D3** an invulnerability gone for when the crowd's too much together: -0.0005 ± 0.0028
  (1001 / 44 / 29); 0.399. Kept: nothing either way, the rule the sounder.
- **D7** a pickup on a floor that hurts costs health to fetch: +0.0001 ± 0.0029 (957 / 37 /
  34). Kept.
- **D1** what only claws or charges and can't get at her isn't shot first: -0.0036 ± 0.0029
  (969 / 40 / 47; HMP -0.010, UV +0.003). Kept, on the watching (MAP11's lost souls behind
  bars); a shade under, to look at if it shows again.
- **A2** her objective thought again when the fight's taken her 256 or more from where the
  route had her: -0.0007 ± 0.0087 (124 / 278 / 324; HMP -0.021, UV +0.020). Kept (the maintainer's:
  "especially the case when an objective becomes significantly farther away").
- The three together: -0.0038 ± 0.0087; 0.395.
- **D2** (a baron fought with a pistol), **D6** (the rocket launcher left a long while): not
  reproduced: the runs they were seen in play differently now, and nothing in the rules was
  found to change without one to trace. **D4** (the blur sphere): she never goes for one; she
  can still walk over one, which is the route planner's to avoid.
- **C2** a walker tracked by its steps (`senses.track_steps`): +0.0022 ± 0.0030 (958 / 42 /
  31); 0.398. Kept.
- **A4** a monster out of sight under 9 tics isn't fought as lost (`engage.lost_after`;
  E1M1's flicker at a window, a level's ammo into the spot it left): +0.0112 ± 0.0083 (185 /
  286 / 259; exits 328 -> 344); 0.409. Kept.
- **What she needs before a farther exit** (from the known-level work, below): something
  needed or urgent (a new gun, ammo when out, health when hurt, armor) whose way is shorter
  than the exit's is had first. Blind: +0.0005 ± 0.0005 (1068 of 1088 the same).
- **An errand pressed on to through a fight only when near** (`errands.press_reach` 768; from
  the known-level work): blind -0.0063 ± 0.0056 (519 / 183 / 186); 0.403. Kept for what it
  does to a level she knows; on a blind one it's nothing either way.
- **B4** side-steps kept near where she took the target on (`steer.side_span` 128, a step
  farther out than that costs `steer.w_span`), an errand's reach judged by the way to it and
  not the straight line, and what a boss level teaches (below): +0.0130 ± 0.0085 (exits 334
  -> 347, unseen damage a minute 3.31 -> 2.99); 0.416. Kept. Spans of 64 and 96 scored less.
- **A gun a monster carries** (game knowledge, as a player has it: a shotgun guy drops a
  shotgun, a chaingunner a chaingun): the nearest such monster she knows of is hunted for a
  gun she hasn't got, and a placed gun of the same kind farther off isn't gone for first.
  With **a pickup on the way** (up to four nearest items whose way is shorter than the
  winning objective's are had first) and **a gun's worth by the monsters met this life**
  (it was every monster known, which on a known level is all of them; a gun not worth its
  way is no longer "needed"): blind -0.0035 ± 0.0059 (651 / 110 / 128), 0.412; known
  +0.0292 ± 0.0099, 0.352 -> 0.381. Kept. `errands.gun_worth` 3 s for 10: nothing either
  way (known -0.003, blind -0.001); left at 10.
- What a monster drops is forgotten between lives (only what the map placed is remembered
  by where it is).
- **A shot's line kept till it's out** (the maintainer's, watching: "often the movement back to
  cover is too quick and the shots hit the wall instead of the enemy", "with the shotgun
  even", "this still happens while moving on stairs"). A bullet leaves the pistol 4 tics
  after the trigger, a shell 3, from where she is then: the fight looked at the line only at
  the press. Now the trigger isn't pulled when the speed she has would have her out of the
  line by then, and she slows for it (else it's out and back round a corner with never a
  shot; the maintainer's); once pulled, her legs wait for the shot if they'd take her out of the
  line; the chaingun, two bullets a press, lets go and waits out its burst. Between shots her
  legs are her own. +0.0302 ± 0.0096 (88 / 365 / 282; exits 327 -> 369; 0.430): for the same
  rounds, 6% more damage; shots with no pellet on anything 18.8% -> 14.8% (the game's own
  count, in the engine patch: the maintainer's "count pellets that hit a non enemy").
- **The trigger let go between shots at what's far** (the maintainer's "advanced trigger
  control"): a bullet's dead straight unless the trigger's been held since the last, so the
  pistol and the chaingun are tapped when holding would land less of its bullets than the
  slower cycle costs (the pistol's 19 tics for 14, the chaingun's 10 for 8: an imp from
  about 440 and 380 off). The trigger's let go only for the tic the gun asks, so the gap is
  the shortest the game allows (measured: 19, and 4 + 6). +0.0090 ± 0.0082 (252 / 238 /
  243; UV +0.020); 0.439; shots wholly missed 14.8% -> 10.7%, more damage for fewer rounds.
  Not by her ammo yet (tapping nearer in when short).
- **A step to where the shot's clear** (seen and no shot: the nearest safe spot round her
  with a line, before backing off as from a ledge's lip; MAP12's stair, a shotgun guy past a
  wall's end, two minutes out of the doorway and back): -0.0052 ± 0.0088. Kept: it's what
  the stuck was.
- **Lost a moment by her eyes, not her ears** (a step heard dated a monster as just seen:
  an arachnotron walking about out of sight, "not lost" 9 tics and "lost" 9, her legs to and
  fro as long as it walked; C2 and A4 together): +0.0046 ± 0.0024 (1010 / 28 / 19). Kept.
- **A key's dead end counted with the key in hand, and no dead end with a way out of the
  level from it** (MAP02 known beforehand: its blue key refused 23 times as "a drop into
  somewhere with no way back", the door it opens being the way on; 6 of 16 runs stood out
  the hour).
- The three without the shot's line: -0.0120 ± 0.0094 against 0.412, not accounted for by
  any one of them (the step -0.005, the eyes +0.005).
- **The mesh, a subsector cut by its lines and not by its segs' ends** (the maintainer's, from the
  watcher: "she can definitely get out. the passage on the bottom is open"). Where the node
  builder split a line the new end is rounded to a whole unit; a seg 6 units long on a wall
  sloping 1 in 20, carried out along a long thin subsector, cut a wedge of MAP24's pit away
  (440 long, 56 wide at its end), the corner beyond it a room with no way out. With **a
  needed pickup that would cut her off waiting while another needed one wouldn't**, and **a
  barrel in the way with nothing to shoot it with failing at once** (it was 20 s stood before
  it): -0.0009 ± 0.0066 (497 / 154 / 139; exits 377 -> 374); 0.438; level-skills never
  beaten 65 -> 57 (first exits on MAP11, E3M4, MAP27, MAP19), E3M9 6 of 16 -> 2, E3M3 15 ->
  12 (not traced; E3M9 is a level of much chance, the maintainer's). Kept.
- **The chaingun's burst and her legs by turns; a trigger pulled on an empty gun begins no
  shot** (both from MAP23's pass, each a stand of minutes with nothing in the log). The
  first was the shot's line rule's own: a line to it, her legs wanting where there's none,
  her legs held for the shot and the shot held for her legs. Now the trigger isn't pulled
  where her speed would have her out of the line, her legs wait a burst out, no second is
  begun, and they're her own 12 tics. The second: the BFG up with fewer than its 40 cells,
  each pull the charge "begun", held still for its spray for good. +0.0006 ± 0.0061 (580 /
  134 / 143; exits 374 -> 375); 0.439. Kept. The console's merge before it: all 1088 runs
  the same to the tic.
- **The stucks of the passes before a known level** (MAP29, MAP18, MAP06, traced one by one
  with the maintainer), those of them that are ordinary play's too: closing in from the standing
  node given up as the other closing-in is, and not stood at with no safe step towards what's
  out of reach; a jump in where she is taken for the teleport ahead only when she's where it
  puts her (the fight had moved her: the way on followed from the wrong place, 42 times); a
  run-jump's sprint called off when it's under 0.7 of the speed it was checked with by where
  she is (a lost soul in the run, off the edge at half speed into a lava trench); a run-jump
  that, fallen short of, leaves her somewhere with no way back is risky; a hunt's spot that
  came up empty isn't gone to again (eight imps on a ledge, 32 trips); the places she got
  stuck get their second go before the walls, once till she knows more; a jump whose run
  crosses a line that moves its own floor is left out. +0.0071 ± 0.0045 (738 / 118 / 87;
  exits 375 -> 380; stalled 65 -> 54); 0.446. MAP05 8 of 16 -> 12, E3M3 10 -> 13, E4M8 5 ->
  7; E4M5 12 -> 7 (not traced: the jumps it no longer takes, likely). Kept.
- **More of the passes' stucks** (MAP19, MAP15, MAP13, MAP09). Ordinary play's too: what
  only claws and can't get at her, and that she's no shot at, isn't stood for or backed off
  from (on a ledge 216 up, ten demons below, 530 s); nothing's backed off or kept off from
  while nothing can hurt her (a sphere's time too); a jump off a lift that isn't coming is a
  miss of the jump, the step over (it was waited under 15 s and planned again the same); a
  plan that counts on something timed that'll have lapsed by the step that needs it is
  planned again without the jump that came too late (`lapses`: nothing for it to catch once
  the next was fixed); and **the jump finder gives what one line moves heights from the one
  state** (it had a run off the top of three steps a line builds needing the top step built
  and the one below not: the stairs to a door never usable, the door jumped at from a lift
  for ten minutes; the maintainer's "must be some issue with what it thinks a sector height is").
  +0.0006 ± 0.0029 (1007 / 22 / 21; exits 380 -> 382; stalled 54 -> 52); 0.447. The finder's
  part: 1083 of 1088 runs the same. Kept, for the passes.
- **Learning by ear** (an allowance: an inference, not a thing seen). Something heard to
  start moving out of her sight within 8 tics of her setting a line off, in a place she's
  seen, is taken for what the line does, as a player takes a lift's clank after a switch for
  the switch's lift. Only what the line does move. (MAP09: a switch in an alcove of a nukage
  pit, its lift round the corner and down three seconds; pressed twice, never learned, the
  pit never left.) With it: a look towards a sound from a floor that hurts when it can't
  hurt her (a suit, the pass), and a sound she's just set off gone to from a floor that
  hurts already. +0.0017 ± 0.0073 (438 / 159 / 171; HMP +0.018, UV -0.014; exits 382 -> 389;
  never beaten 61 -> 55); 0.448. Kept.
- **Closing in is going nearer** (the maintainer's: "I don't understand how they can stall, the
  enemies are right in her face"). Out of her gun's reach, the standing node's "closing in"
  took the steering's step, which keeps to ground she's been on and to the side: MAP07 on
  the easiest skill, a mancubus 600 off across the yard, the super shotgun's reach 480, to
  and fro along the edge of the start's platform for 1000 s with 96 shells and not one
  fired, the route out into the yard never let go on. A step counts when it's within about
  70 degrees of the way to it; else straight at it if that's safe; else the route goes on.
  The same 16 seeds on skill 1: MAP07 3 exits -> 11 (stalled 12 -> 4), MAP25 3 -> 5. HMP and
  UV: +0.0011 ± 0.0064 (544 / 144 / 143; exits 389 -> 393); 0.449. Kept.
- **The two easiest skills** (the maintainer's, to see what she can't beat at all; `out/score/
  easy.tsv`, 8 seeds, and `easy-hard16.tsv`, 16 seeds of the worst eleven on skill 1):
  skill 1 0.826 (427 of 544 out), skill 2 0.720 (357). Never out on skill 1 in 16: MAP21
  (all stalled), MAP20 and MAP23 (dead in 40 s), E4M6 and MAP29 (dead or stalled late), and
  the boss levels E3M8 and MAP30.
- **A torch of another colour is a mark; a well-marked wall is tried as she passes** (the
  maintainer's: MAP32's secrets, "some of the torches next to the walls are different colors than
  the others", and "the player is expected to find them before she encounters the
  cyberdemon"). Of the torches she's seen, those not of the commonest colour mark the wall
  each stands before (`marked`, 2 points: not from the survey the other signs' points are
  from); a wall suspected 6 or more is tried when she's within 448 of where she'd press it
  (a hall's width; it was 128). MAP32, the same 16 seeds on the easiest skill: 5 exits ->
  16, the cyberdemon killed in 14; the baseline's seeds: HMP 1 of 8 -> 6, UV 3 -> 7.
- **A gun's reach by how wide the target is, for the trigger** (the maintainer's: "doesn't the SSG
  reach at that distance, just not optimally?"). Past its reach a gun's still worth a shot
  at what's wide enough that as much lands as on a man at its reach (the super shotgun's
  spread up and down counted): an arachnotron from about 950 with it, a mancubus 800. For
  the trigger only (how she stands to it goes by the plain reach), and not at what she's
  outmatched by: MAP32's cyberdemon, plinked at from across the hall, brought on. MAP07, the
  same 16 seeds: 11 exits -> 14, none stalled. (A dodge biased towards a shooter out of
  reach was tried first and taken out: -0.0076 ± 0.0070, 393 exits -> 383.)
- **What comes back by itself comes back to where it was** when she set it off, not where
  the map began it (`fired_rest`): MAP21, a step of stairs built 64 up with a lift's switch
  on its side, taken for flat floor once the lift had been pressed and not looked at again,
  walked into and "pressed" there 1649 times. Every MAP21 run on the easiest skill stalls
  still: imps out of reach, not traced.
- The four together: +0.0062 ± 0.0085 (253 / 223 / 221; exits 393 -> 400; stalled 46 -> 42;
  a run 6 s longer); 0.456. MAP32 4 of 16 -> 13, MAP31 12 -> 15, MAP10 2 -> 5, MAP06 0 -> 3.
- **A3** (the wait at a lift), **A5** (the edge of her view), **B2, B3**: not done yet.

## A level she knows, and lives (the evaluation asked for 2026-11-10)

Four categories, the same 1088 runs each: blind / 1 life (the score), known / 1 (`score
--known`: a pass through the real level beforehand with nothing able to hurt her, then the
run knowing the map and where every monster starts), blind / 8 lives and known / 8 (`--lives
8`; what a life learned is kept).

| | blind / 1 | known / 1 | blind / 8 | known / 8 |
|---|---|---|---|---|
| at the first measuring | 0.399 | 0.328 | 0.534 | 0.503 |
| at 01fbc35 | 0.412 | 0.381 | 0.555 | 0.553 |

Out by life at 01fbc35, blind / 8: 0.316, 0.383, 0.421, 0.443, 0.458, 0.472, 0.483, 0.489
(known: 0.288, 0.374, 0.417, 0.450, 0.460, 0.475, 0.481, 0.492; sets `cat4-blind8`,
`cat4-known8`).

Out by life, blind / 8, at the first measuring: 0.303, 0.366, 0.394, 0.413, 0.437, 0.449,
0.459, 0.469 (known: 0.244, 0.313, 0.358, 0.379, 0.400, 0.418, 0.429, 0.442).

Knowing the level is still worth less than not knowing it. What was traced: she dies sooner
(a median 67 s for 132 s), going gun to gun across the level straight off (a BFG 4300 units
away as the first thing done). On the eight worst levels, four seeds: the map alone known 15
exits, the monsters alone 24, neither 26, both 10-12: it's the map that hurts, by the
straight lines it lets her take. Fixed since: an errand's reach by its way; a gun's worth by
what she's met; the carried gun; E1M8 (the pass couldn't end on a floor that ends the level
by hurting her, took its end for a trap and refused everything; the ending floor and the
walls a boss's death lowers are now things learned). Open: runs stuck only when known
(MAP02, E1M5, MAP12); "outmatched: keeping clear" walked on along the route; sneaking past
sleepers she knows of. `EVIL_KNOWN_ONLY=map|monsters` knows only the one;
`EVIL_DEBUG_SCOUT=1` keeps the pass's log.

The pass itself falls short: on HMP it saw an exit and nine tenths of the sectors on 40 of 68
levels (four of the rest are boss levels with no exit line), so "known" was partly known
(MAP12 128 of 774 lines, MAP24 250 of 1109). Unable to be hurt, each is somewhere she's stuck
without dying: MAP12's two were the step for a shot and the lost-by-ear above (770 of 774
after). Guns and ammo topped up through the pass: no better (39), taken out. The run's own
patience (300 s with nothing new, an hour; it was 120 s and 1500 s): 47. Still short: MAP06,
08, 13, 14, 15, 19, 21, 22, 23, 24, 28, 29, E1M7, E3M9, E4M2, E4M7, E4M9 (MAP23 and MAP24:
"nothing else to do: for the exit" over and over, not traced yet).

Traced since (the 17): the fight didn't know she couldn't be hurt (outmatched, keeping clear,
off for an invulnerability across the level: MAP13's first street for 300 s): the pass tells
it, as an invulnerability does (MAP06 386 -> 1007 lines, MAP14 781 -> 1629, MAP15 1357 ->
1625, MAP28 453 -> 736). The mesh (above): MAP24 249 -> 1070, MAP19 694 -> 1236, E4M2 411 ->
656, MAP13 551 -> 774. MAP23: her rounds gone on lost souls, a barrel before the switch: not
able to be hurt, she punches it (the maintainer's); 115 -> 168, then a chaingunner seen and not to
be shot, closed in on and lost by turns: the chaingun's deadlock and the empty BFG (above);
with them 390 of 391, out by the exit. The pass's line in the log says why it ended. Still
short: MAP29 (789 of 1152), MAP13, MAP08 (581 of 649). `evil-boom watch ... --known`
shows the pass, tic for tic as a run's; `EVIL_DEBUG_REACH=<tic>` logs what she can get to
then, its polygons and the portals out of it.

Then, the pass only: it fights only what's within 320 of her (a revenant 1400-2000 off was
closed in on and lost by turns, her legs never the route's) and keeps at nothing gone from
sight; the exit's held back for everything safe but not for what's risky (MAP18: down into
the nukage moat to look at a wall, no way out, the exit seen and never taken), and not for
walls. Out by the exit on 57 of 68 (HMP, seed 5), then MAP06, E4M7, MAP08, MAP27, MAP28 with
the jump and stuck rules, then MAP19, MAP15, MAP13 (above); still not: MAP09 (536 of 640
lines, from 364: up the stairs and on, then nothing left to do, not traced) and the boss
levels E3M8 and MAP30 (the boss not killed). In the pass her target's kept to 448 once
hers (at 320 it was hers and not by the tic). `EVIL_DEBUG_JUMPS_INTO=<sector>` prints the
planner's jumps into a sector and whether she believes the heights each needs.

MAP09's out by the exit with learning by ear (795 s, 597 of 640). The survey after it, one
seed: 61 of 68. **One seed a level says where to look, not whether a change helped** (the
maintainer's): five levels that didn't finish on seed 5 after it, on four more seeds each, the
build before against the one with it: MAP24 3 of 4 -> 4, MAP14 0 -> 3, E4M2 2 -> 3, MAP16 4
-> 4, MAP28 3 -> 1; 12 of 20 -> 15. A pass's finishing is a rate. Not finishing on any seed
yet: the boss levels E3M8 and MAP30. Out knowing under four fifths of the map, for leaving
before the risky parts: E3M6, MAP24, E1M3, MAP20, MAP31, E3M5.


---

[📡 free trading signals — daily picks](https://194-242-56-10.sslip.io/m/gh)
