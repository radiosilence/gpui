gpui_platform_ios: Report only the part of the window the software keyboard
covers in `WindowInsets::ime`. A keyboard that was off screen or outside the
window still added its full height.
