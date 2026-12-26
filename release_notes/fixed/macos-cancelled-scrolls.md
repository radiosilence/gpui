gpui_platform_macos: A trackpad scroll or pinch that AppKit cancels, such as two
fingers resting on the trackpad and lifting again, now ends with
`TouchPhase::Cancelled`. It was reported as `TouchPhase::Moved`, so the gesture
never ended.
