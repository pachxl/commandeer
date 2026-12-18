import { Fragment, useLayoutEffect, useRef, useState } from 'react'
import type { PaletteItem } from '../types'
import { scrollToReveal } from '../lib/scroll'
import { UI_STYLE_CHANGE_EVENT } from '../lib/styles'
import ResultRow from './ResultRow'
import SelectionLens from './SelectionLens'

const MAX_HEIGHT = 360
const OVERSCAN = 6

interface ResultsListProps {
  items: PaletteItem[]
  selectedIndex: number
  query?: string
  active?: boolean
  onSelect: (item: PaletteItem) => void
  onHover: (index: number) => void
}

export default function ResultsList({
  items,
  selectedIndex,
  query,
  active = true,
  onSelect,
  onHover,
}: ResultsListProps) {
  const listRef = useRef<HTMLDivElement>(null)
  const selectedRef = useRef<HTMLDivElement>(null)
  const lastMousePos = useRef<{ x: number; y: number } | null>(null)

  const longList = items.length > 24
  const [stride, setStride] = useState(0)
  const [first, setFirst] = useState(0)

  useLayoutEffect(() => {
    const list = listRef.current
    if (!list || !longList) return
    const measure = () => {
      const row = list.querySelector<HTMLElement>('[data-list-index]')
      if (!row) return
      const style = getComputedStyle(row)
      const height = row.offsetHeight
      setStride(height && height + (parseFloat(style.marginTop) || 0) + (parseFloat(style.marginBottom) || 0))
    }
    measure()
    window.addEventListener(UI_STYLE_CHANGE_EVENT, measure)
    return () => window.removeEventListener(UI_STYLE_CHANGE_EVENT, measure)
  }, [longList])

  const windowed = longList && stride > 0
  useLayoutEffect(() => {
    const list = listRef.current
    scrollToReveal(list, selectedRef.current)
    // Fill the new viewport before paint on jumps, ahead of the scroll event.
    if (windowed && list) setFirst(Math.floor(list.scrollTop / stride))
  }, [selectedIndex, stride, windowed])

  const start = windowed ? Math.max(0, Math.min(first, items.length - 1) - OVERSCAN) : 0
  const end = windowed ? Math.min(items.length, first + Math.ceil(MAX_HEIGHT / stride) + 1 + OVERSCAN) : items.length

  // Keep a distant selection mounted for keyboard jumps and the lens without
  // rendering the intervening rows when scrolling with the mouse.
  const indices = Array.from({ length: end - start }, (_, i) => start + i)
  if (selectedIndex < start) indices.unshift(selectedIndex)
  if (selectedIndex >= end && selectedIndex < items.length) indices.push(selectedIndex)
  const remaining = items.length - Math.max(end, selectedIndex + 1)

  // Hover-selection follows *physical* mouse movement only (same guard as
  // ResultsGrid): WKWebView re-fires enter/move events when rows re-rank or
  // scroll under a stationary cursor, which yanked the selection to whatever
  // row sat under the mouse on every keystroke. Coordinates identical to the
  // last event = not a real move, so it is ignored.
  function handleMouseMove(e: React.MouseEvent) {
    const pos = { x: e.clientX, y: e.clientY }
    const last = lastMousePos.current
    if (!last) {
      lastMousePos.current = pos
      return
    }
    if (last.x === pos.x && last.y === pos.y) return
    lastMousePos.current = pos

    const target = e.target as HTMLElement
    const row = target.closest('[data-list-index]') as HTMLElement | null
    if (row) {
      const index = parseInt(row.dataset.listIndex ?? '', 10)
      if (!Number.isNaN(index) && index !== selectedIndex) onHover(index)
    }
  }

  function handleMouseLeave() {
    lastMousePos.current = null
  }

  return (
    <div
      ref={listRef}
      className="palette-results-list"
      data-selection-surface="list"
      data-selection-active={active ? 'true' : 'false'}
      onMouseMove={handleMouseMove}
      onMouseLeave={handleMouseLeave}
      onScroll={windowed ? e => setFirst(Math.floor(e.currentTarget.scrollTop / stride)) : undefined}
      style={{
        position: 'relative',
        // Grid prevents adjacent Onix row margins from collapsing.
        display: 'grid',
        gridTemplateColumns: 'minmax(0, 1fr)',
        gridAutoRows: 'max-content',
        maxHeight: MAX_HEIGHT,
        overflowY: 'auto',
        padding: 'var(--results-list-padding)',
        scrollbarWidth: 'thin',
        scrollbarColor: 'var(--border-strong) transparent',
      }}
    >
      {indices.map((index, i) => {
        const gap = index - (indices[i - 1] ?? -1) - 1
        const selected = index === selectedIndex
        return (
          <Fragment key={items[index].id}>
            {gap > 0 && <div aria-hidden="true" style={{ height: gap * stride }} />}
            <ResultRow
              item={items[index]}
              query={query}
              index={index}
              selected={selected}
              ref={selected ? selectedRef : null}
              onSelect={onSelect}
            />
          </Fragment>
        )
      })}
      {remaining > 0 && <div aria-hidden="true" style={{ height: remaining * stride }} />}
      <SelectionLens containerRef={listRef} targetRef={selectedRef} surface="list" active={active} />
    </div>
  )
}
