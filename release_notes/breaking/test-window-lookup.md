gpui: `PlatformWindow::as_test` is removed. [Look up simulated windows
through the test platform](#migration) without borrowing the application.

## Look up simulated windows

On `TestAppContext`, use `cx.platform().window(handle)` with an
`AnyWindowHandle` or pass `handle.into()` for a typed `WindowHandle`.
On `VisualTestContext`, use `visual.platform_window()` for its own window.

For example, replace a downcast to check for pending work with
`visual.platform_window().frame_scheduled()`. Use `draw_count()` to count
platform draw calls. For methods that moved off `TestAppContext`, see
[test platform and window calls](#test-platform-access).

Use the platform that opened the window. Lookup returns `None` after the
window closes, even if you kept a `TestWindow` for inspection. The visual
context accessor panics if its window is closed. You can inspect a window
during an update, but send simulated events between updates because their
callbacks can update the application.

Use `VisualTestContext::simulate_event` for platform input and
`VisualTestContext::simulate_close` to ask whether a window may close.
`Window::simulate_mouse_move` is deprecated and no longer reveals a hidden
cursor. Inside a window update, use `window.dispatch_mouse_move(position, cx)`
to exercise hover and tooltip handlers directly. Between updates, use
`visual.simulate_mouse_move(position, None, Modifiers::none())` to simulate
platform motion and restore cursor visibility.

Raw close callbacks, inset and appearance simulation, native-view hooks,
keyboard and text input logs, frame wake counts, draw outcome injection,
window-control hit testing and external drag inspection are internal to GPUI.
