gpui_sum_tree: `SumTree::find_exact` with `Bias::Right` returns the item that
starts at the target instead of the one that ends there or none. When nothing
matches, the returned positions are where the search stopped rather than the
end of a leaf.
