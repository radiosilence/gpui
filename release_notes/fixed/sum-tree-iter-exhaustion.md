gpui_sum_tree: `Iter` stays exhausted after returning `None` instead of
starting over, and now implements `FusedIterator`. `last` returns `None` when
no items remain, and `size_hint` no longer overstates how many items are left.
