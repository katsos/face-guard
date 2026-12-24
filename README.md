<div align="center">

<img src="assets/logo.png" width="96" alt="">

# Face Guard

**Stop touching your face. Without anyone watching you.**

A tiny Windows app that notices when your hand settles on your face and nudges you to put it down.<br>
It runs entirely on your PC. No cloud, no account, no pictures saved.

[![Sponsor](https://img.shields.io/badge/Sponsor-%E2%9D%A4-db61a2?logo=githubsponsors&logoColor=white)](https://github.com/sponsors/katsos)
![Windows 11](https://img.shields.io/badge/Windows-11-0078d4)
![Rust](https://img.shields.io/badge/built%20with-Rust-d98324?logo=rust)
[![MIT](https://img.shields.io/badge/licence-MIT-6bd68c)](LICENSE)

<img src="assets/statistics.png" width="860" alt="The Statistics view: a column for each day's touches per hour, beside a panel reading 57% fewer. Example data.">

</div>

## You don't notice you're doing it

Rubbing an eye. Fingers at your lips while you think. A quick scratch of the nose. It happens on autopilot, and that is why willpower doesn't fix it: you can't stop what you don't notice.

Face Guard notices for you. Put a finger on your eyes, nose or mouth for a second and you get a soft chime and a red tint over your
screens. Take it away and it's gone. Keep working; it never takes your mouse or your keyboard.

## Why you'll like it

- **Smart about what counts.** Resting your chin or cheek on your hand is fine. Only fingertips on your eyes, nose or
  mouth set it off. You choose which of them to watch, or switch to your
  whole face.
- **Private by construction.** Each camera picture is analysed in memory and thrown away. There is no networking code in
  the app, so there is nowhere for it to go. Don't take my word for it: the source is right here.
- **Light enough to forget.** One 12 MB program, about 20 MB of memory while minimised, and typically 1 to 2% of the
  processor on the PC it was built on. When nothing moves, it rests.
- **It shows its work.** Open the panel and see what it sees: the zones on your face, all 21 points on each hand, and exactly why
  it decided you were touching.
- **It tells you whether it helps.** Daily statistics compare your latest days with your starting point. Turn on **Count
  silently** for a few days first and you get an honest before and after.
- **Yours to tune.** Turn the knobs for sensitivity, delay and volume, and watch the zone change live.

## Get started

You need Windows 11 (Windows 10 should work but is untested) and a webcam.

1. Download **Face-Guard-1.2.0.zip** from the [latest release](https://github.com/katsos/face-guard/releases/latest) and
   extract it.
2. In that folder, right-click an empty spot, choose **Open in Terminal**, and run:

   ```powershell
   powershell -ExecutionPolicy Bypass -File install.ps1
   ```

That needs no administrator rights. Face Guard starts as an icon next to the
clock (look behind the **^** arrow). Click it to open the panel. Closing the panel leaves the icon, and Face Guard keeps
watching; use **Quit Face Guard** to stop.

The program isn't signed, so Windows may warn you about it. Each release lists the zip's SHA-256 checksum, and you can
always build it yourself.

<details>
<summary><b>Update, uninstall, or build it yourself</b></summary>

To update, quit Face Guard and run the newer version's `install.ps1`. Your settings and statistics stay. To remove
everything:

```powershell
powershell -ExecutionPolicy Bypass -File install.ps1 -Uninstall
```

To build it you need [Rust](https://rustup.rs) with the MSVC tools, and the Windows SDK:

```powershell
git clone https://github.com/katsos/face-guard.git
cd face-guard
cargo build --release
.\target\release\face-guard.exe
```

`package.ps1` (PowerShell 7) runs all checks and builds the release zip.

</details>

## Good to know

- **Fingers near an eye still count.** If you rest your head with your fingertips beside your eye, turn the Zone knob
  down a little.
- **On a video call?** Pause Face Guard first. Windows normally gives the camera to one app at a time.
- **Drinking coffee may count.** The camera sees in 2D, so a hand in front of your face looks like a hand on it. A longer
  delay helps.
- **It's a habit nudge, not a medical device.**

| Tray icon | Meaning |
| --- | --- |
| Green | Watching |
| Red | You're touching your face |
| Blue | No face in view |
| Grey | Paused, camera off |
| Amber | Camera missing, or another app is using it |

<details>
<summary><b>How it works</b></summary>

1. A small face detector finds your face, eyes, nose and the corners of your mouth. Each gets a small zone that follows
   your head's size and tilt.
2. A palm detector looks for hands nearby, and a second model places 21 points on each.
3. A fingertip inside a zone is a touch. In whole-face mode there is one big oval, and three knuckles count too. If it
   lasts as long as your delay, you get the alert.

It looks about once a second when nobody is there and up to 8 times a second when a hand is near. The models run in pure
Rust through [rten](https://github.com/robertknight/rten).

A touch counts in the statistics from half a second, whatever your delay is, so changing the delay can't flatter your
numbers. Each choice of face parts has its own statistics, because the counts can't be compared. They are lines of
numbers in `face-guard-stats.csv`, next to the program.

| File | Job |
| --- | --- |
| `src/vision.rs` | runs the models |
| `src/watch.rs` | decides what a touch is |
| `src/stats.rs` | counts and compares days |
| `src/camera.rs` | reads the webcam |
| `src/panel.rs`, `src/window.rs` | draw and run the panel |
| `src/main.rs` | tray, alerts, startup |

```powershell
cargo test --release
cargo run --release --example probe -- live 15                  # what it sees, as numbers only
cargo run --release --example probe -- panel photo.jpg out.png  # the panel, showing a photo
```

</details>

## Thanks

The detection design and models come from [Habit Guard](https://github.com/bugraskl/habit-guard) by Buğra Şıkel
([MIT](LICENSE-HABIT-GUARD)). The models are YuNet (MIT) and Google's MediaPipe hand models (Apache-2.0); see
[`models/NOTICE.md`](models/NOTICE.md). Face Guard itself is [MIT](LICENSE).

## Support Face Guard

Face Guard is free, open source and has nothing to sell you: no ads, no tracking, no premium tier. If it helps you keep
your hands off your face, you can help keep it going.

<div align="center">

### [❤ Sponsor me on GitHub](https://github.com/sponsors/katsos)

A star helps other people find it, too.

</div>
