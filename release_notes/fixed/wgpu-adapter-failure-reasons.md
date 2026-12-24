gpui_renderer_wgpu: When a window can't open because every GPU adapter was
rejected, the error now gives the reason for each one. The reasons were only
logged. If no adapters are found for the window's surface, the error says what
happened to each graphics backend.
