gpui_sum_tree: `TreeMap::remove_range` does nothing when `end` is before
`start`. It duplicated the keys between them.
