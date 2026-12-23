# Face Guard

A Windows tray app that watches your webcam and alerts you (chime + red screen tint) when your hand
stays on your face. One Rust executable; no administrator rights, no Python, no OpenCV.

- **Private:** pictures live in memory for one analysis and are never saved. No networking code.
- **Light:** looks 1 to 8 times a second and skips the models while nothing moves.

## Install

Unpack the zip and run `powershell -ExecutionPolicy Bypass -File install.ps1`. It copies the program to
`%LOCALAPPDATA%\Programs\Face Guard`, adds it to the Start menu and starts it. Run a newer version's `install.ps1` to
update (settings and statistics stay), or `install.ps1 -Uninstall` to remove everything. The program is not signed, so
Windows may warn about it on other computers.

## Use

The tray icon is green (watching), red (hand on face), blue (no face in
view), grey (paused) or amber (camera missing or in use). Right-click it to pause, start with Windows, open the settings
or quit. **Pause before a video call:** Windows normally gives a camera to one app at a time.

It starts as a button on the taskbar. Click that (or the tray icon) to open the panel; closing the panel puts it back
on the taskbar and watching goes on. "Quit Face Guard" in the panel or the tray menu ends it.

The panel shows the live camera picture with the face, the face zone, every hand point and the reason for the
decision, above knobs for zone, delay and volume. Changes apply at once and are kept in `face-guard.toml` next to the
executable. The preview exists in memory only while it is shown. Keys: Tab, arrows, Space, Shift for fine steps, Esc.

**Statistics** shows touches per hour watched for each day and compares your latest days with your first ones, or with
days on which "Count silently" was on. A touch is a hold of half a second or more, whatever the Delay knob says. Only
numbers are kept, one line per day, in `face-guard-stats.csv` next to the executable.

## Develop

`package.ps1` runs the lints and tests and builds the release zip. It needs Rust (MSVC) and the Windows SDK.

    cargo test --release
    cargo build --release
    cargo run --release --example probe -- panel photo.jpg out.png   # the settings window, showing a photo
    cargo run --release --example probe -- live 15      # what the watcher sees, numbers only

`src/vision.rs` runs the models, `src/watch.rs` decides, `src/stats.rs` counts, `src/camera.rs` reads the webcam,
`src/main.rs` is the tray app, `src/window.rs` the settings window and `src/panel.rs` its drawing.

Known limit: the camera sees in 2D, so a hand held in front of the face counts as touching it.

Detection design and models come from [Habit Guard](https://github.com/bugraskl/habit-guard) (MIT,
`LICENSE-HABIT-GUARD`); model licences are in `models/`.
