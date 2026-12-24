gpui: `TestAppContext::add_empty_window` and `add_window_view` now return
owned visual test contexts. [Borrow the context at the call site](#migration)
instead of calling `VisualTestContext::into_mut`, which has been removed.

## Use owned visual test contexts

If your tests already pass the context as a mutable reference, replace:

```rust
let cx = cx.add_empty_window();
exercise_window(cx);
```

with:

```rust
let mut cx = cx.add_empty_window();
exercise_window(&mut cx);
```

For `add_window_view`, bind the tuple's context as `mut` in the same way. If
you used `VisualTestContext::from_window(...).into_mut()`, leave off
`.into_mut()` and borrow the owned value where needed. An owned visual context
keeps its application alive even if the parent `TestAppContext` is dropped.
