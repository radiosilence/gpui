gpui: `ApplicationHandle` and `AsyncApp` now offer `try_read` and `try_update`.
Match `AppAccessError` to distinguish a released application, shutdown, and
conflicting borrows. `AsyncApp::try_read_global` returns `None` when the app
is unavailable.
