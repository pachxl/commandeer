// Minimal-scroll replacement for Element.scrollIntoView({ block: 'nearest' }):
// WKWebView (macOS) interprets 'nearest' by recentering the element, which
// makes the selection jump to the middle of the viewport when paging through a
// long list. Like SelectionLens, use offsets relative to the positioned
// surface so CSS zoom doesn't scale the scroll distance on keyboard jumps.
export function scrollToReveal(container: HTMLElement | null, el: HTMLElement | null) {
  if (!container || !el) return
  const top = el.offsetTop
  const bottom = top + el.offsetHeight
  if (top < container.scrollTop) container.scrollTop = top
  else if (bottom > container.scrollTop + container.clientHeight) container.scrollTop = bottom - container.clientHeight
}
