// Keep the palette window sized to its content.
//
// Extracted from Palette.tsx.
//
// Windows: grow immediately but let smaller results settle before moving the
// bottom edge. Rust positions the window once per show with the top fixed at
// ~20% of the monitor. A small dead-band skips sub-2px changes.
// Re-asserted on focus because a size set while hidden isn't always honoured.
//
// Linux/Wayland (cosmic-comp): the palette is a layer-shell surface whose size
// comes from the GTK size request, so resizes go through the backend's
// resize_palette (in-place, no flicker). Linux/X11 has no layer shell — the
// window is a normal toplevel positioned by the backend on show, so it uses the
// same setSize path as Windows.

import { useCallback, useEffect, useRef, type RefObject } from 'react'
import { getCurrentWindow } from '@tauri-apps/api/window'
import { LogicalSize } from '@tauri-apps/api/dpi'
import {
  IS_LINUX,
  IS_MAC,
  IS_WINDOWS,
  envInfo,
  recenterPalette,
  resizePalette,
  resizePaletteWindow,
} from '../lib/tauri'

const SHRINK_DEBOUNCE_MS = 100

// Base (unscaled) logical widths of the palette window. The scale factor
// multiplies the active style's width and is applied as a CSS zoom on the
// content, so the whole palette grows/shrinks uniformly.
export const DEFAULT_PALETTE_WIDTH = 669
export const ONIX_PALETTE_WIDTH = 770

export interface UsePaletteWindowSize {
  // The unscaled wrapper whose measured height drives the window height.
  sizeRef: RefObject<HTMLDivElement>
  // The scaled palette container (focused on slider steps).
  containerRef: RefObject<HTMLDivElement>
}

export function usePaletteWindowSize(
  scale: number,
  baseWidth = DEFAULT_PALETTE_WIDTH,
  animateMacHeight = false,
): UsePaletteWindowSize {
  // sizeRef is the *unscaled* wrapper we measure; its height already includes
  // the inner zoom (the zoomed content lays out scaled in the wrapper), so it is
  // the final logical window height. Width is derived from the scale directly.
  const sizeRef = useRef<HTMLDivElement>(null)
  const containerRef = useRef<HTMLDivElement>(null)
  const scaleRef = useRef(scale)
  scaleRef.current = scale
  const baseWidthRef = useRef(baseWidth)
  baseWidthRef.current = baseWidth
  const lastHeightRef = useRef(0)
  const lastWidthRef = useRef(0)
  const shrinkTimerRef = useRef<number | null>(null)
  const pendingSizeRef = useRef<{ width: number; height: number; recenter: boolean; animated: boolean } | null>(null)
  const applyingSizeRef = useRef(false)

  // ResizeObserver can report several layout phases for one render. Serialize
  // native operations and collapse any queued phases to the newest geometry so
  // a slow Wayland IPC/setSize cannot finish after a newer capsule/panel size.
  const flushPendingSize = useCallback(async () => {
    if (applyingSizeRef.current) return
    applyingSizeRef.current = true
    try {
      while (pendingSizeRef.current) {
        const next = pendingSizeRef.current
        pendingSizeRef.current = null
        if (IS_LINUX && (await envInfo()).wayland) {
          await resizePalette(next.height, next.width)
          continue
        }
        if (IS_MAC && next.animated) {
          await resizePaletteWindow(next.width, next.height, true)
          continue
        }
        await getCurrentWindow().setSize(new LogicalSize(next.width, next.height))
        if (next.recenter) await recenterPalette()
      }
    } catch (error) {
      console.error('Failed to resize palette window:', error)
    } finally {
      applyingSizeRef.current = false
      // A final ResizeObserver callback may land between the loop condition and
      // the flag reset. Start one more drain rather than strand that geometry.
      if (pendingSizeRef.current) void flushPendingSize()
    }
  }, [])

  const clearShrinkTimer = useCallback(() => {
    if (shrinkTimerRef.current !== null) window.clearTimeout(shrinkTimerRef.current)
    shrinkTimerRef.current = null
  }, [])

  const applySize = useCallback(
    (shrinkDue = false) => {
      clearShrinkTimer()
      const el = sizeRef.current
      if (!el) return
      const h = Math.ceil(el.getBoundingClientRect().height)
      if (!h) return
      const w = Math.round(baseWidthRef.current * scaleRef.current)
      const widthChanged = w !== lastWidthRef.current
      const previousHeight = lastHeightRef.current
      // Skip only when nothing meaningful changed (small height churn while typing
      // is absorbed by the dead-band; a width change always goes through).
      if (!widthChanged && Math.abs(h - previousHeight) < 2) return
      if (shrinkDue && h >= previousHeight) return
      if (IS_WINDOWS && !shrinkDue && !widthChanged && h < previousHeight) {
        // Keep comparing against the applied height until the timer remeasures.
        shrinkTimerRef.current = window.setTimeout(() => applySize(true), SHRINK_DEBOUNCE_MS)
        return
      }
      lastHeightRef.current = h
      // Re-center only when the width actually changes (scale), not on the height
      // churn from typing. Guard against the first apply (no prior width yet).
      const shouldRecenter = widthChanged && lastWidthRef.current > 0
      lastWidthRef.current = w
      const reducedMotion =
        typeof window.matchMedia === 'function' && window.matchMedia('(prefers-reduced-motion: reduce)').matches
      const shouldAnimate =
        animateMacHeight && IS_MAC && !reducedMotion && !widthChanged && previousHeight > 0 && h - previousHeight >= 8
      pendingSizeRef.current = { width: w, height: h, recenter: shouldRecenter, animated: shouldAnimate }
      void flushPendingSize()
    },
    [animateMacHeight, clearShrinkTimer, flushPendingSize],
  )

  // Re-apply the window size whenever the scale changes, even if the measured
  // height happens to land within the dead-band (width still needs updating).
  useEffect(() => {
    lastHeightRef.current = 0
    void applySize()
  }, [scale, baseWidth, applySize])

  useEffect(() => {
    const el = sizeRef.current
    if (!el) return
    const observer = new ResizeObserver(() => {
      void applySize()
    })
    observer.observe(el)
    const unlistenPromise = getCurrentWindow().onFocusChanged(({ payload: focused }) => {
      if (focused) {
        // Force a re-apply even if the height didn't change while hidden
        lastHeightRef.current = 0
        void applySize()
      }
    })
    return () => {
      clearShrinkTimer()
      observer.disconnect()
      void unlistenPromise.then(unlisten => unlisten())
    }
  }, [applySize, clearShrinkTimer])

  return { sizeRef, containerRef }
}
