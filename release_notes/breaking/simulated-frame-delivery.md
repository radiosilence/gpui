gpui: Simulated windows no longer redraw automatically after app updates.
[Drive test frames explicitly](#migration) with `run_frame()`
or use `run_until_parked_with_frame()` to drain tasks before and after a tick.
`RequestFrameOptions` gains `bypass_inactive_throttling`.

## Drive test frames explicitly

On `TestAppContext` and `VisualTestContext`, keep `run_until_parked()` for
tests that only need ready tasks to finish. Opening a window still draws its
root, but `add_empty_window()` and `add_window_view()` no longer drain tasks
or run next-frame callbacks before returning.

Remove calls to `TestAppContext::skip_drawing()`. To test state without
rendering a view, create it as an entity instead of mounting it as a window
root. If it needs a window, use `cx.add_empty_window()` and create the
entity in that visual context.

If a test relies on a task drain to update layout, change the call before
inspecting rendered state. In this example, the `content` element fills the
window and starts wider than 640 px. Use a build with debug assertions:
`debug_bounds` returns `None` when selectors aren't recorded.

Before:

```rust
cx.simulate_resize(size(px(640.), px(480.)));
cx.run_until_parked();
assert_eq!(cx.debug_bounds("content").unwrap().size.width, px(640.));
```

After, if only layout needs to change:

```rust
cx.simulate_resize(size(px(640.), px(480.)));
cx.run_frame();
assert_eq!(cx.debug_bounds("content").unwrap().size.width, px(640.));
```

Call `run_frame()` between updates. It delivers one tick to each scheduled
window in the app, even when called on a visual context. It does not poll
tasks. Use it to inspect a loading indicator before pending work completes.
If you need ready tasks to run before and after that tick, use
`cx.run_until_parked_with_frame()` instead. Neither helper advances virtual
time or delivers follow-up frames. Advance the clock separately for animations.

For one window, use `cx.platform_window().simulate_scheduled_frame()` on a
`VisualTestContext`. Use `cx.platform_window().force_frame()` only when you
need a redraw and presentation even without a pending request.
`Window::simulate_next_frame` is deprecated. If you only need the callbacks
and their count, use `window.run_next_frame_callbacks(cx)` inside the update.

`VisualTestContext::simulate_event` delivers a pending frame for its window
before hit testing. To test pointer input against the last rendered layout,
call `Window::dispatch_event` inside a window update with a pointer event.

The test context's `dispatch_action` and keystroke helpers redraw a dirty
window before resolving the focused handler, without delivering a display
tick. To dispatch an action without that redraw, use `Window::dispatch_action`
inside a window update. Direct key events still redraw a dirty window.

Scheduled test ticks bypass the inactive-window limit, including for windows
opened by application code. To test normal pacing, use
`cx.platform_window().simulate_frame_request(Default::default())`.
This method now returns whether the callback ran, not whether it drew.
Use a semicolon if you need to discard the result in a closure returning `()`.
Platform backends constructing `RequestFrameOptions` without
`..Default::default()` must add `bypass_inactive_throttling: false` to
preserve normal pacing.
