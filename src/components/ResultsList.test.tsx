// @vitest-environment jsdom

import { cleanup, fireEvent, render } from '@testing-library/react'
import { afterEach, expect, it, vi } from 'vitest'
import { UI_STYLE_CHANGE_EVENT } from '../lib/styles'
import ResultsList from './ResultsList'

const items = Array.from({ length: 50 }, (_, i) => ({ id: String(i), label: 'Visual Studio Code ' + i, icon: 'file' }))

afterEach(() => {
  cleanup()
  vi.restoreAllMocks()
})

it('renders all rows without a measurement and highlights only matching label characters', () => {
  const { container } = render(
    <ResultsList items={items} selectedIndex={0} onSelect={vi.fn()} onHover={vi.fn()} query="vsc" />,
  )
  expect(container.querySelectorAll('[data-list-index]')).toHaveLength(50)
  const matches = container.querySelectorAll('[data-selected] span span')
  expect(Array.from(matches, el => el.textContent)).toEqual(['V', 'S', 'C'])
})

it('preserves absolute indices, selection and spacer heights through scrolling, jumps and style changes', () => {
  const height = vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockReturnValue(30)
  vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(360)
  vi.spyOn(HTMLElement.prototype, 'offsetTop', 'get').mockImplementation(function (this: HTMLElement) {
    return Number(this.dataset.listIndex) * 30
  })
  const props = { items, onSelect: vi.fn(), onHover: vi.fn() }
  const { container, rerender } = render(<ResultsList {...props} selectedIndex={0} />)
  const list = container.querySelector<HTMLElement>('[data-selection-surface]')!
  const rows = () => list.querySelectorAll(':scope > [data-list-index]')
  const spacers = () =>
    Array.from(list.querySelectorAll<HTMLElement>(':scope > [aria-hidden]:not([data-selection-lens])'))
  expect(rows().length).toBeLessThan(25)
  expect(spacers()[0].style.height).toBe((items.length - rows().length) * 30 + 'px')

  fireEvent.scroll(list, { target: { scrollTop: 1140 } })
  expect(rows().length).toBeLessThan(25)
  expect(list.querySelector('[data-selected]')).toBe(rows()[0])
  const last = list.querySelector('[data-list-index="49"]')!
  fireEvent.mouseMove(last, { clientY: 10 })
  fireEvent.mouseMove(last, { clientY: 11 })
  fireEvent.click(last)
  expect(props.onHover).toHaveBeenCalledWith(49)
  expect(props.onSelect).toHaveBeenCalledWith(items[49])

  rerender(<ResultsList {...props} selectedIndex={5} />)
  expect(list.scrollTop).toBe(150)
  expect(list.querySelector('[data-selection-lens]')?.getAttribute('data-visible')).toBe('true')
  height.mockReturnValue(44)
  rows()[0].setAttribute('style', 'margin: 1px 5px')
  fireEvent(window, new Event(UI_STYLE_CHANGE_EVENT))
  expect(spacers()[0].style.height).toBe((items.length - rows().length) * 46 + 'px')
  rerender(<ResultsList {...props} items={items.slice(0, 24)} selectedIndex={0} />)
  expect(rows()).toHaveLength(24)
  expect(spacers()).toHaveLength(0)
})
