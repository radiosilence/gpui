gpui: Test and benchmark contexts now use `ApplicationHandle` instead of
exposing `AppCell`, `AppRef` and `AppRefMut`. [Use scoped application
access](#migration) to read app state and flush effects after updates.

## Replace raw application borrows in tests and benchmarks

Use `cx.read(|app| ...)` and `cx.update(|app| ...)` for scoped access on
`TestAppContext`, `VisualTestAppContext` and `BenchAppContext` instead of
borrowing the app directly.

On the two test contexts, replace `cx.app.clone()` with
`cx.application_handle().clone()` to retain a strong handle across callbacks.
Use `cx.application_handle().to_async()` for a weak handle.

The test macros now run tests taking `&App` or `&mut App` in a scoped
application update. Synchronous effects flush when the outermost update
returns. Take `&mut TestAppContext` instead if you need separate update
boundaries within the same test.
