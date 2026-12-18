import { getHighlightPositions, highlightSegments } from '../lib/fuzzy'

export default function HighlightedLabel({
  text,
  query,
  selected,
}: {
  text: string
  query?: string
  selected: boolean
}) {
  if (!query) return text
  const positions = getHighlightPositions(query, text)
  return highlightSegments(text, positions).map((part, i) =>
    part.matched ? (
      <span key={i} style={{ fontWeight: 600, color: selected ? 'inherit' : 'var(--accent)' }}>
        {part.text}
      </span>
    ) : (
      part.text
    ),
  )
}
