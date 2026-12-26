gpui_platform_macos: Report a trackpad gesture that ends before it begins, as
two fingers resting and lifting do, as `TouchPhase::Cancelled` rather than as
movement of a gesture that never ends.
