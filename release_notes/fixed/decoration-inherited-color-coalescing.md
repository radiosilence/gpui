gpui: Coalesce adjacent text decorations that inherit their color from the
text. Underlines and strikethroughs with `color: None` now merge with adjacent
runs that resolve to the same effective color instead of being split at every
decoration run boundary.
