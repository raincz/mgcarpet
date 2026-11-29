# MC1 / Hidden Worlds music law (decompile + shipped-EXE trace)

Scope: which song MC1 (and Hidden Worlds) plays during **gameplay**, and when it changes.
Citations: `reference/remc1/sub_main.cpp:<line>` (remc1), `reference/remc1hw/sub_main.cpp`
(remc1hw), and CARPET.EXE / HIDDEN.EXE **file offsets** (CARPET = VA + 0x187F8).
Traced 2026-11-25. **Landed 2026-11-29** in `crates/mgc-app/src/lib.rs` (`mc1_song_roll` /
`mc1_song_track`, state `LoadedLevel::mc1_song_state`, restart step in `restart_level`),
replacing the interim `cgame{1 + level % 3}` cycle. Tests: `mc1_song_tests`.

Player ground truth: in retail the song does change on a permadeath restart, and the
level → song mapping looks arbitrary past the first few levels. Both are explained below.
The player's first impression ("levels 1-3 = songs 1, 2, 3") came from cgame1 and cgame2
sounding very much alike; a deliberate retail walk-through later showed the phase skip.

---

## 1. The law

In `TopProcedure_340B0_34470` (remc1 :41490-41610 — the top-level game loop, NOT the sim):

```text
on ENTERING a level:          p = str_AE408->var_u16_17        // the 0-based level number (:41569)
before EVERY level attempt:   p = 9377 * p + 9439              // 16 bits are all that matter (:41580)
                              song = p % 3 + 1                 // var_u32_576 (:41581)
                              sub_5D290_5D7A0(song)            // play it (:41582)
```

- The roll is gated on `byte_939CC && byte_939CD && word_939D6` (music initialised, music
  on, the bank has songs).
- **Song index = MUSIC0-0.TAB record index.** Record 0 is the header pseudo-entry
  (`mgc-import` `sound::parse_bank` skips it); records 1-4 are `cgame1`, `cgame2`, `cgame3`,
  `csetup`. Song 4 (csetup) is what the menu screens request (`sub_5D290(4)`, :58992 /
  :59803), so song N = `cgameN` in the port's naming.

## 2. Shipped binary (outranks the listing)

CARPET.EXE:

```text
4cace  8b 35 08 e4 01 00     mov  0x1e408,%esi
4cad4  66 8b 76 11           mov  0x11(%esi),%si        ; SEED: low 16 bits = var_u16_17
 ...
4cb0f  cmpb $0,0x39cc / cmpb $0,0x39cd / cmpw $0,0x39d6 ; the three gates
4cb2b  69 f6 a1 24 00 00     imul $0x24a1,%esi,%esi     ; 9377
4cb36  81 c6 df 24 00 00     add  $0x24df,%esi          ; 9439
4cb3e  0f bf c6              movswl %si,%eax            ; sign-extended low half
4cb41  f7 f1                 div  %ecx                  ; ecx = 3, unsigned
4cb43  42                    inc  %edx                  ; song = rem + 1
4cb44  89 93 40 02 00 00     mov  %edx,0x240(%ebx)      ; var_u32_576
4cb52  e8 ..                 call sub_5D290_5D7A0
```

- `p` is a **register-held local** (`%esi`), not the sim's LCG, and no global. Its high
  half holds leftover pointer bits, but only the low 16 bits reach the modulo, and those
  depend only on the low 16 bits of the seed.
- The `movswl` sign-extension cannot change the result: `0xFFFF0000 ≡ 0 (mod 3)`. remc1's
  `uint16 % 3` is therefore exact.
- The loop body never writes `%esi`.
- **HIDDEN.EXE is identical**: seed load at `0x4d08f`, roll at `0x4d0e6` (same bytes;
  remc1hw :38114-38126).

## 3. When it re-rolls

After `GameLoop_34610` returns, the end flags (`var_u16_13325`, per-player +0x340D) choose
the path (remc1 :41595-41610; EXE `4cb78-4cc2b`):

| `flags & 6` | path | effect on the song |
|---|---|---|
| `== 4` | `sub_408D0_40C10` (EXE call `0x590c8`) reloads the level in place, then loops to `4cb0f` | **re-roll from the advanced `p`** — no re-seed |
| bit 2 set | completed: `flags = 2`, `sub_448E0`, `var_u16_17++`, out to the outer loop | the next level re-seeds from its own number |
| otherwise | `flags = 8`, out to the outer loop | re-seeded on the next entry |

Writers that select the in-place restart (`|= 0xC`, or `= 12`):

- control command `0xF` — the restart after the last life (permadeath), remc1 :48625;
- the `r` key, :20269;
- control command `0x1C`, :48809.

The `f` key (`|= 4`, :20277) takes the same path. So **the first attempt at a level always
plays the same song**, and each in-place restart is a fresh roll (the song changes with
probability about 2/3).

Pause (`p`, :20070) and the music toggle (:20111) replay the stored `var_u32_576`
without rolling.

## 4. Why the mapping looks arbitrary

Without the 16-bit wrap, `p % 3 = (2L + 1) mod 3` (9377 ≡ 2, 9439 ≡ 1), which is a clean
three-song cycle. Every wrap (`65536 ≡ 1 mod 3`) shifts the phase by one, and a wrap
happens about every 7 levels. The result is runs of the cycle with a skip between them.

First-attempt songs (displayed level = 0-based + 1):

```text
level  1- 10:  2 1 3 2 1 3 1 3 2 1
level 11- 20:  3 2 1 2 1 3 2 1 3 2
level 21- 30:  3 2 1 3 2 1 3 1 3 2
level 31- 40:  1 3 2 1 2 1 3 2 1 3
level 41- 50:  2 3 2 1 3 2 1 3 1 3
port today:    1 2 3 1 2 3 1 2 3 ...
```

Restart sequence, as a generator: `p = seed; repeat { p = (9377*p + 9439) & 0xFFFF; song = p % 3 + 1 }`.

## 5. Port implementation (player-ruled 2026-11-29)

- App-level only. The roll lives outside the sim, so replays and conformance are untouched.
- State: one `u16` per level session. Seed it with the level number on level entry, step it
  once per attempt, including every in-place restart (the port's permadeath restart and
  any restart-level command).
- Mid-level saves: NOT carried (player ruling). A load is a level entry and rolls the
  first-attempt song afresh.
- A restart stops and restarts the music even if it rolls the same song (retail's
  `sub_20E60` stop after every attempt). MC2's map-type track is untouched by restarts.
- MP / custom-level entry: retail seeds from `var_u16_17` whatever the entry path
  (campaign, `-level`, :42325).
