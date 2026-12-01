# Input on the real iOS runtime

How a tap, swipe, key or button reaches an unmodified app running on Apple's
runtime under Sable. Code: `modules/sable/src/input.rs` (the protocol), the
input section of `modules/sable/agent/SableAgent.m` (delivery inside the app),
and `modules/sabled/src/daemon.rs` (timing for each API call).

## Protocol

sabled writes JSON lines to the app's `--input` FIFO. Sable parses them
strictly (`input::parse_with_receipt`: one flat object, at most 512 bytes, coordinates
inside the screen in points). The agent's `wait_input` call (`x16 =
0x0AB20003`) then receives each event as a 128-byte record:

| line | record |
|---|---|
| `{"type":"touch","phase":"began|moved|ended|cancelled","x":X,"y":Y}` | kind 1, phase 1–4, one finger |
| `{"type":"touch","phase":"...","touches":[[X,Y],...]}` | kind 1, up to 5 fingers |
| `{"type":"key","usage":U,"down":B}` | kind 4, HID keyboard usage (page 7) |
| `{"type":"button","button":"home|lock|volume_up|volume_down","down":B}` | kind 6 |
| `{"type":"orientation","orientation":"..."}` | kind 7 |
| `{"type":"quit"}` | kind 3 |

Older agents use `wait_event` (`0x0AB20001`, touch began/ended only), which
still works.

For a settling action, sabled tags the final event with a positive 32-bit
`receipt` when the agent advertises `input_receipts` on the frame notify
FIFO. A touch is acknowledged after UIKit dispatches that timestamped event
and the agent runs its post-input render pass. The notify line is
`input_complete ID`, including when the pixels are unchanged. Older agents
cannot confirm delivery and their actions return `settled: false`.

## Delivery

- **Touches** become IOHIDEvent digitizer events: a hand with one finger child
  per touch, display integrated, aimed at the app or keyboard window's CAContext, with
  per-phase masks. They are enqueued with `-[UIApplication _enqueueHIDEvent:]`.
  Each event carries the time it arrived from Sable, so a busy main thread does
  not distort gesture velocities.
- **Keys** become HID keyboard events. UIKit itself turns them into a
  `UIPhysicalKeyboardEvent` (`-_setHIDEvent:keyboard:` with the GSKeyboard it
  keeps for the sender) and handles them through `_handleKeyboardPressEvent:`,
  so key commands and `pressesBegan:` work. A plain enqueued key event is
  dropped, because no keyboard device is registered for the sender.
  When UIKit does not insert the key itself, the agent asks
  `keyboardInput:shouldInsertText:isMarkedText:` and sends the text through
  `UIKeyInput`. Return reaches `textFieldShouldReturn:` through that path.
- **Software keyboard.** UIKit presents its in-process keyboard in a
  `UIRemoteKeyboardWindow`. On iOS 27 the agent handles FrontBoard's request
  for a keyboard input scene and pairs it with the app scene. Sable composites
  the keyboard window above the app and sends a touch sequence to the window
  hit by its first contact. When the keyboard opens on an empty field, the
  agent supplies TextInput's sentence-start state so UIKit can apply the
  field's capitalization setting. `sable device keyboard NAME hardware` hides the
  software keyboard on subsequent app launches. `software` restores it.
- **Home and lock** update the scene's settings (`foreground`), as SpringBoard
  does. **Orientation** sets the scene's `interfaceOrientation` (its frame stays
  the display's, as on the device) and UIKit lays the window out turned. In
  landscape the agent's frames turn with it: wider than tall, the app upright,
  as the Simulator's screenshots show it, and touches are in the turned
  screen's points. `landscape_left` is the device turned left (the
  Simulator's Rotate Left: interface orientation 3, the Dynamic Island on the
  left); `landscape_right` the other way. Framed screenshots draw the device
  turned the same way.
- **After each event**, the agent lays out the key window, flushes
  CoreAnimation and asks for a frame. UIKit's update cycle can stop ticking
  under Sable (with a focused text field, or during scroll deceleration), and
  the change would otherwise wait for a later event to be drawn.

## Timing (sabled)

| call | events |
|---|---|
| tap | began, 60 ms, ended |
| long_press | began, `duration_ms`, ended |
| swipe | began, cubic ease-out moves at 60 Hz over `duration_ms`, 10 resting moves (±0.05 pt, 16 ms apart), ended |
| pinch | two fingers, moves at 60 Hz, 100 ms rest, ended |
| type_text | per character: [shift down] key down, key up [shift up], 12 ms apart |

Calls return when the screen has been still for 0.4 s (at most 5 s).

## Comparing with the real Simulator

`SABLE_AGENT_INPUT=FILE` (a JSONL script; `{"type":"wait","ms":N}` keeps the
timing, `{"type":"shot","name":S}` marks a screenshot point) replays the same
events inside the app on the real Simulator. Insert the agent with
`SIMCTL_CHILD_DYLD_INSERT_LIBRARIES`. Results are in
[support-matrix.md](support-matrix.md).
