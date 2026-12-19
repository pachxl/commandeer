import { commandsToFlatItems } from '../src/lib/paletteItems'
import { computeMatchedItems, parseAtQuery } from '../src/lib/paletteModes'
export const queries = 'co cod code st ste stea term vis wind wi sys pho mixe vo voL abcxyz pro proj se ser'.split(' ')
export function fixture(count: number) {
  const words =
    'Visual Studio Code Terminal Browser Windows Spotify Open Work Project Music Download Tools Client Guide Settings Script Command Game Audio Volume Mixer Timer Capture Calculator Control Quick Build Installer Folder Server Dark Blue Editor Image Photo Teams Launch Display Record Firefox Steam File Pilot Platform Custom Dev Notes Search Change System Screen Discord Resource Reset Restart Status'.split(
      ' ',
    )
  let seed = 123
  const word = () => words[(seed = (seed * 16807) % 2147483647) % words.length]
  const overrides: Record<string, { pinned: boolean }> = {}
  const rawItems = commandsToFlatItems(
    Array.from({ length: count }, (_, i) => {
      const label = word() + ' ' + word() + ' ' + i
      const folderName = ['Apps', 'Bookmarks', 'Tools', 'Apps', 'Scripts'][i % 5]
      if (i % 39 === 0) overrides[i] = { pinned: true }
      const description =
        folderName === 'Bookmarks' ? 'Firefox - https://' + word() + '.example/' + word() + '/' + i : 'Open ' + label
      return {
        id: String(i),
        source: i % 5 === 4 ? 'script' : 'app',
        icon: 'app',
        label,
        folderName,
        description,
        keywords: [word(), word()],
      }
    }),
  )
  return (query: string) =>
    computeMatchedItems({
      query,
      rawItems,
      overrides,
      at: parseAtQuery(query, false),
      currentStep: null,
      providerCommands: [],
      isSliderStep: false,
      isFormStep: false,
      isInputStep: false,
    })
}
