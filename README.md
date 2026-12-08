# My Digital Well Being for desktop

My Digital Well Being for Windows (Tauri 2; this repo was the OneLifeStack desktop app). Sign in with your OneLifeStack
account to see where your time goes on this computer, and, with sync on, on your phone too. Plan: onelifestack-app
`docs/superpowers/plans/2026-11-30-p5-desktop.md`.

What happens to your data:
- Tracking is off until you allow it. The app notes which program is in front and for how long, never window titles,
  what is on your screen or what you type.
- With sync off (the default), screen time and reminders stay on this computer.
- With sync on, they are sent to your OneLifeStack account and kept for 13 months. The server can read them (they are
  everyday data, not end-to-end encrypted). You can delete them at any time.

Built on the Predator through the homelab orchestrator's worker (issues labelled `predator` + `kind:desktop`).
Unsigned preview builds until the owner sets up code signing.
