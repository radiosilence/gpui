gpui: Added `compile_shaders_ahead`, which hands over the shader programs an
app will draw so that they are compiled on a background thread as a window
opens, before a frame waits for them. Metal only; other renderers compile a
program as it is first drawn. The windows of a Metal device now share the
programs compiled for it.
