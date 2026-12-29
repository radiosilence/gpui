gpui: Defer clearing the event arena while an enclosing `flush_effects` call is
active, preventing a use-after-free when a subscriber calls `App::shutdown`
while borrowing an emitted event.
