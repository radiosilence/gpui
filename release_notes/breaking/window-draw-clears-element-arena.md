gpui: `Window::draw` now clears the element arena before returning and returns
`()` instead of `ArenaClearNeeded`, which has been removed. Replace
`window.draw(cx).clear(cx)` with `window.draw(cx)`.
