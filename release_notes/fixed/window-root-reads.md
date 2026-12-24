gpui: Reading a window's root through its handle now returns an error instead
of panicking if the window is already being updated. Root lookups do not
start a window update.
