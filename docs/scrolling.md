# Scrolling

Import the components from `ui/vertical_scroll.slint`. Give the view a bounded height.

* Wrap ordinary layouts in `ScrollColumn`. It measures the children. Use `VerticalScrollView` for an editor or virtual list and supply the full `content-height`. Size children to `visible-width`. Call `reveal(top, bottom)` for keyboard navigation.
* For uniform rows put `FixedRows` inside the view. Set `count`, `row-height`, `view-height` and `view-top` relative to the section. Repeat `visible-count` delegates starting at `first`. See the file groups and history in `ui/git.slint`.
* For varying heights use `RowHeights` in `src/ui/row_heights.rs`. Measure visible rows first, then small batches. Use `view-top` to find the window, position it at the prefix height and bind the full total. Pass accumulated changes above the anchor as `correction`. See `src/ui/transcript_scroll.rs` and `ui/chat.slint`. Only live logs need `follow-end`.
* Use `HorizontalViewport` with `HorizontalScrollbar` for horizontal strips. For two axes bind the horizontal bar to the vertical view's `content-x`. An external model such as terminal scrollback can own the offset and handle `VerticalScrollbar.seek-to` and `move-by`.

The window routes wheel steps. Leave pixel gestures to Slint. Check both ends, resizing, content removal and a drag across the full track.
