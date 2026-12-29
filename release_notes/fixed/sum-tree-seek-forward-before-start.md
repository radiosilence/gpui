gpui_sum_tree: `Cursor::seek_forward`, `slice`, `suffix` and `summary` include
the tree's items after `prev` moves the cursor before the first one. They
skipped to the end of the tree.
