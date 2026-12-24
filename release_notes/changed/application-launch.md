gpui: `Application` now constructs `App` and registers the `on_reopen`
handler when `run` or `run_embedded` starts. The text system and executors
remain available during configuration.
