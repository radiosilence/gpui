http_client: Skip invalid or blank proxy URLs when looking up proxy environment
variables. An empty or whitespace-only `NO_PROXY` no longer hides a nonempty
`no_proxy` exclusion list.
