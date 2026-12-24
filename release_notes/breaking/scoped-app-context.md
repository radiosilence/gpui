gpui: `AppContext` now requires only `read_app` and `update_app`.
`Entity::as_mut` requires `BorrowMut<App>`. `VisualContext` and
`BorrowAppContext` are now `WindowContext` and `GlobalContext`.
[Update your context implementations and imports](#migration).

## Migrate application, window and global contexts

**Embedded applications.** `ApplicationHandle` implements `Clone` and
`AppContext`. Its `update` method flushes synchronous effects before
returning. Use `read` for read-only
access. Between event-loop turns, `ApplicationHandle::open_window` accepts
builders that borrow local data. During an update, use `App::open_window` to
queue the request.

**Application contexts.** For a context holding an `ApplicationHandle`,
implement:

```rust
impl gpui::AppContext for MyContext {
    fn read_app<R>(&self, read: impl FnOnce(&gpui::App) -> R) -> R {
        self.app.read(read)
    }

    fn update_app<R>(&mut self, update: impl FnOnce(&mut gpui::App) -> R) -> R {
        self.app.update(update)
    }
}
```

Remove `AppContext::as_mut` from manual implementations. Keep overrides
that handle a released app. If `new` and `insert_entity` only differ from
the defaults because they associate entities with a window, override
`update_for_entity_creation` once for both.

**Direct borrowing.** Implement `Borrow<App>` and `BorrowMut<App>`.
`#[derive(AppContext)]` now generates both for contexts holding `&mut App`;
remove any duplicate implementations.

In generic code, replace `cx.as_mut(&entity)` with `entity.as_mut(cx)` and
require `C: std::borrow::BorrowMut<gpui::App>` for the context. If you only
have `C: AppContext`, use `entity.update(cx, ...)` or
`cx.update_app(|app| { *entity.as_mut(app) = value; })` instead.

**Window contexts.** Replace `VisualContext` with `WindowContext` in
imports, trait bounds and derives. The old trait and derive names remain
deprecated aliases. If you implement the trait manually, add
`update_context_window` alongside `window_handle` and `update_window_entity`.
For a context holding a window handle and an application context with
`type Result<T> = gpui::Result<T>`, use:

```rust
fn update_context_window<R>(
    &mut self,
    update: impl FnOnce(&mut gpui::Window, &mut gpui::App) -> R,
) -> gpui::Result<R> {
    self.window.update(&mut self.app, |_, window, cx| update(window, cx))
}
```

`new_window_entity`, `replace_root_view` and `focus` use that method by
default. `update_window_entity` remains separate because the entity's current
window can differ from the context's window.

**Global state.** Replace `BorrowAppContext` with `GlobalContext` in imports
and trait bounds. The old name remains a deprecated alias.
