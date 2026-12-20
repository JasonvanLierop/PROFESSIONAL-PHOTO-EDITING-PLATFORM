# The photo catalogue (`native/crates/pe-catalog`)

The installable app keeps its library in one SQLite file, `<name>.pecatalog`. Photos stay where
they are on disk; the catalogue refers to them by path and recognises them by content. What the
user does to a photo (ratings, keywords, edits) is also written to a small sidecar file next to
the original, so a lost catalogue can be rebuilt and edits travel with the files.

The crate replaces the web app's IndexedDB catalogue (`src/modules/catalog`) for the native
builds. It has no UI and no Tauri code; the app-wiring task exposes it as Tauri commands.

## Design in short

- **SQLite through `rusqlite`, SQLite bundled** (3.55, with FTS5): one file, transactions, a
  full-text index, and the same behaviour on every platform. No ORM.
- **One writer, several readers.** `Catalog` is `Send + Sync`. Writes go through one connection
  in `IMMEDIATE` transactions; reads use a small pool of read-only connections, each read in its
  own transaction, so it sees one consistent state. WAL mode lets reads run during a write. Every
  method blocks; the app calls them from a blocking thread pool (`tauri::async_runtime::spawn_blocking`).
- **Errors, never panics.** Every method returns `Result<_, pe_catalog::Error>`: `Corrupt` (not a
  catalogue, or damaged), `NewerSchema` (made by a newer app), `NotFound`, `InvalidInput`,
  `SidecarConflict`, `Io` (with the path) and `Sqlite`.
- **No SQL from strings.** Queries are fixed text. Filters compile to fixed fragments chosen by the
  filter's shape, with every value a bound parameter (`filter.rs`); full-text queries quote each
  word, so FTS syntax typed by the user is plain text.
- **The file's content identifies it**: a BLAKE3 hash of its size, first 64 KiB and last 64 KiB
  (`quick_hash`, `hash.rs`). Reading two blocks keeps import and relinking fast on large RAW files
  and on network drives, and still tells apart any two real photos. Import uses it to skip
  duplicates and to follow moved files; relinking uses it to find them.
- **History as changes.** The web app keeps 200 full copies of the settings per photo (issue
  #12). Here the oldest entry holds full settings and every later one only the change from the
  one before (`patch.rs`): 200 steps on a 200 KB edit with masks take 0.8 MB instead of 40 MB.

## Schema (version 1)

Migrations are numbered by SQLite's `user_version`; `application_id` is `0x50454341` ("PECA"),
so other SQLite files are refused. Entry `i` of `schema::MIGRATIONS` upgrades version `i` to
`i + 1`, each in its own transaction; released entries are never edited. Opening a catalogue
from a newer app is an error (`NewerSchema`), not a downgrade. Tests run every migration from
an empty file and from every older version, and check that a failing step leaves the previous
version intact.

| Table | Holds |
| ----- | ----- |
| `files` | One row per original on disk: `path` (absolute, UTF-8, unique), `size`, `modified_ms`, `quick_hash`, `kind`, `raw_format`, `mime_type`, `missing`, and the sidecar state (`sidecar_hash`: BLAKE3 of the sidecar as last written or read; `sidecar_dirty`: changes not yet written). |
| `photos` | One row per catalogue entry. Internal `pk`, the app's UUID `id`, `file_id`, `master_pk` + `copy_name` for virtual copies, library fields (`file_name`, `folder`, ratings, flag, label, favourite, stack, trash), the camera metadata in columns (make, model, `camera` display name, lens, ISO, aperture, shutter, focal length, capture date, EXIF size, orientation, GPS, …), `title`, `caption`, and `capture_time` (the capture date, or the import time as local wall-clock time: what date filters and sorting use, as `captureTime` in query.ts). |
| `keywords`, `photo_keywords` | Keyword names once; per photo in order, `source` 0 for the user's keywords, 1 for AI content labels. |
| `albums`, `album_photos` | Albums, collections (`parent_id`) and smart collections (`filter`: a `Filter` as JSON). |
| `edits` | Current develop settings (the pep-edit `settings` JSON) of photos that have an edit, the history entry they belong to, `edited` (differs from the defaults), `updated_at`. |
| `edit_history` | Up to 200 entries per photo: label, time, and full settings (oldest) or a change. |
| `snapshots` | Named settings per photo. |
| `develop_defaults` | The settings a fresh import gets, for RAW and for other photos; the app sets them at start. |
| `kv` | App data from the web key/value store (workspaces, export presets, shortcuts). |
| `photos_fts` | FTS5 index (`unicode61`, accents removed) over file name, title, caption, keywords and AI labels, camera, lens, folder and copy name; triggers keep it current. |

Triggers also count changes to everything a sidecar holds in `files.sidecar_dirty`, so
`write_sidecars` knows what to write without the app keeping track.

Settings are stored in serde_json's canonical form (sorted keys), so equal settings are equal
text; `edited` compares with `develop_defaults`.

## Mapping from the web catalogue (IndexedDB `photo-editing-platform`, version 2)

| IndexedDB store | Catalogue |
| --------------- | --------- |
| `photos` | `photos` + `files` + `photo_keywords` (keywords, `aiLabels`) + `album_photos` (`albumIds`). Ids are kept. `virtualCopyOf` becomes `master_pk`. `hash` (SHA-256 of the whole file) is replaced by `quick_hash`, computed from the file. |
| `originals` | Not stored: the blobs are written out as files (see the migration plan) and referred to by path. Two web photos sharing one blob become two files. |
| `previews` | Not stored. Thumbnails and previews are a cache the app regenerates (a later task: a preview cache folder next to the catalogue). |
| `edits` | `edits` + `edit_history` (as changes) + `snapshots`, through `put_edit_document`. History entry ids become positions. |
| `albums` | `albums`. `rules` + `match` become a `Filter`: `all` → `{"type":"all"}`, `any` → `{"type":"any"}` (an `any` without rules matched everything on the web: migrate it as an empty `all`). Each rule maps to `text`, `number`, `flag`, `colorLabel`, `kind`, `favorite` or `edited`; a `captureDate` rule keeps its value. |
| `presets`, `presetFiles` | Not here: presets move to the preset library (`pe-presets`, a later task). |
| `kv` | `kv`, unchanged. |
| `syncBases`, `cloudDeletedAt` | Dropped: the native app has no cloud sync. |

Behaviour that differs from the web catalogue, on purpose:

- **Search** matches the start of words (any case, accents ignored) through the FTS index, and
  also searches titles, captions and copy names. The web app matched substrings anywhere.
- **Keyword `eq`** matches when any one keyword equals the value; the web compared with the
  joined list.
- **Rename** changes the catalogue name only, as on the web; **remove** never touches the
  original or its sidecar.
- **Duplicates**: the web "duplicate photo" (a second independent entry with its own blob) maps
  to a separate file at migration; in the native app the same is a virtual copy.

## Sidecars

Name: the original's full file name plus `.pepedit` (`IMG_0001.CR3.pepedit`), so `IMG_0001.CR3`
and `IMG_0001.JPG` never share one, and Lightroom's `.xmp` files are never touched.

```json
{
  "format": "pep-sidecar",
  "version": 1,
  "original": { "fileName": "IMG_0001.CR3", "size": 24117248, "quickHash": "…" },
  "photos": [
    {
      "fileName": "IMG_0001.CR3",
      "rating": 4, "flag": "pick", "colorLabel": null, "favorite": false,
      "title": "Morning", "keywords": ["harbour", "boats"],
      "settings": { "…": "pep-edit settings" },
      "snapshots": [{ "id": "…", "name": "Bright", "createdAt": 0, "settings": {} }],
      "updatedAt": 1734000000000
    },
    { "copyName": "Copy 1", "fileName": "IMG_0001.CR3", "rating": 2, "keywords": [], "settings": {} }
  ]
}
```

- One entry per catalogue entry of the file: masters first, then virtual copies by `copyName`.
  `settings` and `snapshots` are exactly the pep-edit fields; the undo history stays in the
  catalogue. Absent `settings`: the photo has no edit.
- **Versioning**: `format` and `version` are read first. A reader refuses a version newer than it
  knows (and says so); a version adds fields only in a way older readers can ignore, or it gets
  a new number. Unknown fields are ignored.
- **Ownership**: the catalogue replaces a sidecar only if the file there is absent or has the
  BLAKE3 the catalogue last wrote or read (`files.sidecar_hash`). Anything else is a conflict
  (`SidecarOutcome::Conflict`): another device or a sync tool wrote it. The app then offers
  "load theirs" (`load_sidecar`, which becomes a history step) or "keep mine"
  (`write_sidecar(id, force: true)`).
- **Atomic writes**: a temporary file in the same folder (`.<name>.<pid>-<n>.tmp`, opened with
  `create_new`), `fsync`, ownership checked again, then renamed over the old one. A failed write
  removes the temporary file and leaves the old sidecar as it was. A folder in the sidecar's
  place is never replaced, not even with `force`.
- **Reading at import**: a new file's sidecar is applied while importing it (ratings, keywords,
  edits, snapshots, and its virtual copies are recreated). An unreadable sidecar, one for another
  version of the file (`quickHash` differs) or a bad entry gives a warning in the import report;
  the photo is imported anyway.

## Import

`import(sources, options, progress)` takes files and folders (recursively, in path order). Only
the app's accepted extensions are picked up (the 26 of `fileTypes.ts`); hidden entries (`.name`,
macOS `._name`) and links to folders are skipped. For each file:

- a known path with the same size and modification time: unchanged (not even read);
- a known path whose content changed: its record is updated, the photos keep their edits;
- the same content as an original whose path is gone: that original moved; it is relinked (see
  below);
- the same content as an original that still exists: a duplicate, skipped (`skip_duplicates`);
- otherwise a new photo, with the folder relative to the imported folder's parent, the metadata
  from `options.metadata_reader`, the import keywords/album/artist/copyright, and its sidecar.

Files are read outside the database lock and stored 500 per transaction. A file that cannot be
read or is not a photo goes into `report.failed` (with `retryable` for timeouts); only a database
error stops an import. Paths that are not valid Unicode are refused per file.

`check_originals` marks missing files (and ones that are back); `relink_folder(folder)` looks for
missing originals in a folder by size and quick hash (file names decide between equal files;
what stays ambiguous is listed, not guessed); `relink(id, path)` does it for one photo after
checking the content.

A relinked original takes all its photos (virtual copies too) to the library folder a fresh
import of the new path gives: relative to the parent of the imported folder (import) or of the
searched folder (`relink_folder`), and the name of the file's own folder for `relink` by hand
(as when that one file is imported). Folder filters, the folder list and search follow.

## Migration plan from IndexedDB

Run once, when the installable app first starts with an existing web catalogue in its webview
(the web build keeps IndexedDB):

1. The page reads every store with the existing repository code and sends the records to a Tauri
   command in batches (photos with their edit documents; albums; kv).
2. Originals: each `originals` blob is written to `<library folder>/Imported from browser/<folder>/<fileName>`
   (a name is made unique if taken), then `add_photo(path, PhotoRecord { id, … })` stores the photo
   with its id, catalogue fields, metadata, keywords and AI labels. Virtual copies follow their
   master (`virtual_copy_of`).
3. `put_edit_document` stores each edit (history trimmed to 200 and stored as changes),
   `save_album` each album (rules → `Filter`, as in the mapping), `set_value` each kv record.
4. `write_sidecars` writes the sidecars. The IndexedDB database is kept until the user deletes it
   from the settings, so a failed migration can be repeated (ids are kept, so a second run finds
   the photos already there).

## API for the Tauri commands

All types serialise as camelCase JSON matching `src/modules/catalog/types.ts` where the web app
has the same thing. Every method blocks: call it from `spawn_blocking`.

| Area | Methods |
| ---- | ------- |
| Open | `Catalog::open(path)`, `path()`, `schema_version()`, `set_develop_defaults(raw, other)` (at every start) |
| Import | `import(sources, &ImportOptions, progress) -> ImportReport`, `add_photo(path, &PhotoRecord)` |
| Read | `photo(id)`, `photos(ids)`, `query(&PhotoQuery)` (filter, trash, sort, descending, collapse stacks, offset, limit), `query_ids`, `count`, `folders()`, `camera_names()`, `lens_names()`, `keywords()`, `original_path(id)` |
| Library | `set_rating`, `set_flag`, `set_color_label`, `set_favorite`, `update_metadata(ids, &MetadataPatch)`, `set_keywords`, `change_keywords(ids, added, removed)`, `set_ai_labels(id, labels, version)`, `rename(pairs)`, `trash`, `restore`, `remove`, `create_virtual_copy`, `stack(ids)` (first is the cover), `unstack` |
| Albums | `albums()`, `album(id)`, `create_album(name, kind, parent, filter)`, `save_album(&Album)`, `delete_album`, `add_to_album`, `remove_from_album` |
| Edits | `edit(id) -> Option<EditState>`, `commit_edit(id, settings, label)`, `undo`, `redo`, `go_to_history(id, index)`, `history_settings(id, index)`, `add_snapshot`, `rename_snapshot`, `delete_snapshot`, `restore_snapshot`, `edit_document(id)`, `put_edit_document(id, &EditDocument)` |
| Sidecars | `write_sidecars() -> Vec<SidecarOutcome>` (after changes, debounced), `write_sidecar(id, force)`, `sidecar_status(id)`, `load_sidecar(id)` |
| Originals | `check_originals()`, `relink_folder(folder, progress)`, `relink(id, path)` |
| App data | `value(key)`, `set_value(key, value)`, `update_value(key, change)` |

`Filter` is the JSON the library's filter bar and smart collections send, tagged by `type`:
`all`/`any` (`filters`), `not` (`filter`), `text` (`field`: fileName, camera, lens, folder,
keyword, title, caption; `op`: eq, neq, contains, notContains; `value`), `number` (`field`:
rating, iso, aperture, shutter, focalLength, captureDate, importedAt; `op`: eq, neq, gte, lte),
`flag`, `colorLabel`, `kind`, `favorite`, `edited`, `missing`, `album` (`id`; a smart collection
expands to its filter), `folder` (`path`, with its subfolders), `search` (`text`) and `ids`.

## Performance

`cargo run --release -p pe-catalog --example catalog_bench` (20,000 synthetic files, 4 KB each,
on the development container):

| Step | Time |
| ---- | ---- |
| Import 20,000 files (with metadata, FTS, sidecar lookups) | 3.0 s (6,600 files/s) |
| Import again, nothing changed | 79 ms |
| Rate and pick 6,667 photos | 64 ms |
| Smart collection (5 rules): count / first 200 by date | 2.8 ms / 6.0 ms |
| Full-text search (2 words): count / first 200 | 2.9 ms / 11.6 ms |
| Library first page, stacks collapsed | 23 ms |
| All 20,000 ids | 7 ms |
| Catalogue size | 17 MiB |

Real imports are bound by reading the files and their metadata; the catalogue's own part is
the time above.
