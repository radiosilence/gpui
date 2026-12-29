gpui_sum_tree: `SumTree::edit`, `TreeMap::extend` and `TreeSet::extend` no
longer store a key more than once when a batch repeats it. The last insert of
a key wins, and an insert takes precedence over removals of the same key.
