import { commandsFromRecords } from './snapshot'
import type { Command, CommandProvider } from '../types'
import { listBookmarks, openUrl, type Bookmark } from '../lib/tauri'

function bookmarkCommand(bookmark: Bookmark): Command {
  return {
    id: `bookmark:${bookmark.url}`,
    label: bookmark.name,
    description: `${bookmark.browser} · ${bookmark.url}`,
    icon: 'bookmark',
    source: 'bookmark' as const,
    folderName: 'Bookmarks',
    keywords: [bookmark.name, bookmark.url, bookmark.browser],
    actionLabel: 'Open',
    data: bookmark,
    action: async () => {
      await openUrl(bookmark.url)
    },
  }
}

// The flat snapshot already contains name, URL and browser. Never ask
// the browser for a second copy when the user pauses between keys.
const fromRecords = commandsFromRecords<Bookmark>(bookmarks => {
  return bookmarks.map(bookmarkCommand)
})

export async function loadBookmarkCommands(): Promise<Command[]> {
  return fromRecords(await listBookmarks())
}

export const bookmarksProvider: CommandProvider = {
  id: 'bookmarks',
  name: 'Bookmarks',
  priority: 10,
  refreshable: true,
  getCommands: loadBookmarkCommands,
}
