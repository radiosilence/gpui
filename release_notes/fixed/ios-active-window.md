gpui_platform_ios: Return the key window from `App::active_window`. It always
returned `None`, so `App::dispatch_action` only ran global action handlers and
never reached the window. Code that already has a `Window`, such as a click
listener, should call `Window::dispatch_action`, as on other platforms.
