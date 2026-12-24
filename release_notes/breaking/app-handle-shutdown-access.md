gpui: `ApplicationHandle` and `AsyncApp` now report shutdown consistently.
[Handle unavailable app state](#migration) when your code can run during shutdown.

## Handle unavailable app state

The infallible read and update methods panic while the app waits for its quit
futures. If your code can run during that wait, use `try_read` or `try_update`
and handle `AppAccessError::Quitting`.

`AsyncApp::open_window` reports an unavailable app in the returned task's
result. Handle the error when awaiting the task.
