gpui_platform_linux: Credential storage on Linux, FreeBSD and illumos now
requires the `keyring` feature, enabled by default. If you set
`default-features = false` on `gpui_platform` or `gpui_platform_linux`, add
`keyring` to that dependency's features to keep credential storage. Without
it, credential reads, writes and deletes return an error.
