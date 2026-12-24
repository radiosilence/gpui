gpui: `App::clear_globals` and `Window::set_modifiers` are deprecated.
[Use a fresh test app or simulate input](#migration) instead of changing
state silently.

## Replace silent state changes in tests

For isolated globals, use `cx.new_app()` to start another application on the
same test scheduler. To remove one global from the existing app, use
`cx.update(|app| app.remove_global::<MyGlobal>())`. Unlike `clear_globals`,
`remove_global` schedules observers and panics if the global is absent.

Replace `window.set_modifiers(modifiers)` inside a window update with
`visual.simulate_modifiers_change(modifiers)` between updates, where `visual`
is the window's `VisualTestContext`. This delivers a modifier event to
handlers and drains ready tasks.
