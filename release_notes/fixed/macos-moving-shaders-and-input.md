gpui_platform_macos: Fix a window standing still for up to a second at a time,
and dropping input, while a shader moves under a scroll. The thread presenting
moving shaders no longer holds up the main thread as it waits for a drawable,
the two no longer both present at one refresh, and a window whose last frame
could not be drawn, or holds a native view, keeps its shaders moving.
