# Key Manager Mechanics & Ghidra-Decompiled Specification

Source binary analysed with Ghidra 12.2 (`craft-anything` Deep mode): `E:\ATNSOFT Key Manager\keymanager.exe` (PE32 x86, ImageBase `0x00400000`, SHA-256 `f22b6235e058aeec953daacfc0de2da61d980f14924be7edd22cf68d082ce86d`).

## 1. Decompiled Core Architecture & Hook Rules

| Mechanism | Verified Rule / Constant | Function Address & Evidence |
|---|---|---|
| Keyboard low-level hook | `WH_KEYBOARD_LL = 13`; disambiguates `VK_SHIFT (0x10)` via `scan == 0x136`, `VK_CONTROL (0x11)` via `scan == 0x11d`, `VK_MENU (0x12)` via `scan == 0x138`; sets extended bit `0x100` when `(flags & 1) != 0` | `FUN_00428535` (`0x00428535`), `ev_4e25ba7e46ab8abe4ad24a0d2d830f607fe0347cfdf60dd1f344ae04094f20bd` |
| Mouse low-level hook | `WH_MOUSE_LL = 14`; maps L/R/M/X1/X2/WheelUp/WheelDown/WheelLeft/WheelRight to internal codes `0xF4236..0xF423E` | `FUN_00428997` (`0x00428997`), `ev_cc60cac4d7a8516a03b716d2811772fa8f088766170b1cc65a9d29377b184f77` |
| Modifier bitmask (`DAT_0061ea94`) | `0x01`=LAlt, `0x02`=RAlt, `0x04`=LCtrl, `0x08`=RCtrl, `0x10`=LShift, `0x20`=RShift, `0x40`=LWin, `0x80`=RWin; 16 user-defined modifiers at `0x61F1B4..0x61F2B4` (16 × 16 bytes) | `FUN_00428535` (`0x00428535`) & `FUN_00428997` (`0x00428997`) |
| `dwExtraInfo` sentinels | `0xFE99` = internal synthetic input (always ignored by hooks); `0xFE98` = replayed short press from cancelled long press (skips long-press table); `0xFE95` = direct global remap output (skips direct-remap table) | `FUN_00428535`, `FUN_00428997`, `FUN_00427a2b` (`ev_17284d0cf3a7c136485bf623d2ad56e1bfa7515649ec7f9bea326124e4250a07`) |
| Safety modifier reset | Pressing `Ctrl+Shift+Esc` (`vk == 0x1B`) or `Ctrl+Alt+Delete` (`vk == 0x2E`) clears `DAT_0061ea94 = 0` so modifiers never stick | `FUN_00427a2b` (`0x00427a2b`) |
| Pause bypass rule | While paused (`DAT_0061ea50 != 0`), ONLY action type `0x0E` (`KeyManagerControl`) with sub-op `0` (`PauseToggle`) or `2` (`Unpause`) executes | `FUN_00427a2b` (`0x00427a2b`) |
| `SendInput` extended-key rule | Always sets `KEYEVENTF_EXTENDEDKEY` for `RShift (0xA1)`, `RCtrl (0xA3)`, `LWin (0x5B)`, `RWin (0x5C)`, `RAlt (0xA5)`; mouse wheel delta = `±120` (`±0x78`) | `FUN_00429730` (`0x00429730`), `ev_98c293bb25f402a77d2c70dc5c46c892ff7c0061b0dabe4cfbb186bcd0960f77` |
| Condition evaluator | Evaluates Caps Lock (`0x14`), Num Lock (`0x90`), Scroll Lock (`0x91`), Fullscreen (`FUN_0042220a`), Foreground thread `GetKeyboardLayout`, and Exception entries (`1`=Folder prefix, `2`=Exact exe path, `3`=Case-sensitive window title substring) | `FUN_004445b8` (`0x004445b8`), `ev_bd151996b76e104de49691ef50c159ccddc22c91e241cfb59db5512a120f9bf3` |
| Main window layout | Toolbar buttons `23×22` and `24×22` px, `7` px group gap, 2-pane status bar, full-client `TreeView`, `WTSRegisterSessionNotification` | `FUN_0040b5c3` (`0x0040b5c3`), `ev_9bd7fec0a1b4136704e5aef24d61a726701284b3dbad5fde4767b4a8e3851afb` |

## 2. Decompiled Formulas & Exact Numeric Constants

| Parameter | Value / Formula | Unit | Source Function |
|---|---|---|---|
| Mouse long-press threshold | `GetTickCount() - down_tick > tacts * 100` (if `<= tacts * 100`, replays original click with `0xFE98`) | ms (`100 ms / tact`) | `FUN_00427a2b` (`0x00427a2b`) |
| Keyboard long-press rule | Counts OS auto-repeat `WM_KEYDOWN` events (`count += 1`, if `count > 1000` reset to `800`); fires when `count == tacts`; if released with `count == 0`, replays original key with `0xFE98` | repeat tacts | `FUN_00427a2b` (`0x00427a2b`) |
| Long-press tact range | `1..=50` (`SetRange(1, 0x32)`) | tacts | `FUN_004480ab` (`0x00448886`) |
| Second-press rule | Consecutive key/mouse match against latched `DAT_00617278` (or `DAT_0061727c` after long press); cleared immediately on the next input event | consecutive press | `FUN_00427a2b` (`0x00427a2b`) |
| Macro recorder blink timer | `300` (`SetTimer(..., 1, 300, NULL)`) | ms | `FUN_00407c15` (`0x00407cb6`) |
| Settings binary version | `3` or `4` (verified in header & footer of `settings.dat`) | version | `FUN_00426f98` (`0x00426fa0`) |
| Default macro record start/stop hotkey | `VK_F12` (`0x7B = 123`), scan `0x58 = 88` | vk / scan | `FUN_00426f98` (`0x00426fa0`) |
| Paste / get-selected-text delay | default `300`, range `0..=10000` | ms | `FUN_00426f98`, `FUN_00445ddf` (`0x00445ddf`) |
| Key sequence inter-press delay | default `10`, range `0..=3000` (`0xBB8`) | ms | `FUN_00426f98`, `FUN_00445ddf` |
| Type text inter-press delay | default `10`, range `0..=3000` (`0xBB8`) | ms | `FUN_00445ddf` (`0x00445e26`) |
| Sequence step delay max | `1_000_000_000` (`0x3B9ACA00`) | ms | `0x00406a08` |
| Sequence cursor coordinate bounds | `-16000..=16000` | px | `0x00406a38`, `0x00406a6b` |
| Popup menu offset bounds | `-32000..=32000` | px | `0x0041059c..0x00410625` |
| Active window move bounds | `-32000..=32000` | px | `0x00415b7e..0x00415ba5` |
| Active window resize bounds | `0..=32000` | px | `0x00415c34`, `0x00415c42` |
| Volume / JPEG quality bounds | `0..=100` | % | `0x00415951` |
| User-defined modifier slots | `16` (`(0x61F2B4 - 0x61F1B4) / 16 = 16`) | slots | `FUN_00428535` (`0x00428535`), Dialog 199 |
| Extended clipboard slots | `10` (estimated — Dialog 115 combo box populated dynamically) | slots | Dialog 115 (estimated) |
