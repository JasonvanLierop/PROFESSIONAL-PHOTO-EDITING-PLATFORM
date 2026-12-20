"use client";

import { useMemo, useState } from "react";
import { createId } from "@/lib/id";
import type { Album, SmartRule } from "@/modules/catalog";
import { useCatalog } from "@/state/catalogStore";
import { useView, type Source } from "@/state/viewStore";
import { folderTree, RECENT_WINDOW_MS } from "@/state/visiblePhotos";
import { IconButton } from "../ui/Button";
import { Icon, type IconName } from "../ui/Icon";
import { Section } from "../ui/Section";
import { SmartCollectionDialog } from "./SmartCollectionDialog";

function sameSource(a: Source, b: Source): boolean {
  return JSON.stringify(a) === JSON.stringify(b);
}

function Row({ icon, label, count, active, onClick, depth = 0, actions }: {
  icon: IconName;
  label: string;
  count?: number;
  active: boolean;
  onClick(): void;
  depth?: number;
  actions?: React.ReactNode;
}) {
  return (
    <div className={`group flex items-center rounded ${active ? "bg-panel-3 text-text" : "text-dim hover:bg-panel-2 hover:text-text"}`}>
      <button type="button" onClick={onClick} className="flex min-w-0 flex-1 items-center gap-2 px-2 py-1 text-left text-xs pointer-coarse:py-2.5" style={{ paddingLeft: 8 + depth * 12 }}>
        <Icon name={icon} size={14} />
        <span className="truncate">{label}</span>
        {count !== undefined && <span className="ml-auto text-[10px] text-faint">{count}</span>}
      </button>
      {/* Shown on hover, for the open source, and while focus is in the row, so keyboard and touch users reach them too. */}
      {actions && <span className={`${active ? "flex" : "hidden"} pr-1 group-focus-within:flex group-hover:flex`}>{actions}</span>}
    </div>
  );
}

/** Library sources: catalog views, folders, albums, collections and smart collections. */
export function SourcesPanel() {
  const photos = useCatalog((s) => s.photos);
  const albums = useCatalog((s) => s.albums);
  const saveAlbum = useCatalog((s) => s.saveAlbum);
  const deleteAlbum = useCatalog((s) => s.deleteAlbum);
  const addToAlbum = useCatalog((s) => s.addToAlbum);
  const source = useView((s) => s.source);
  const setSource = useView((s) => s.setSource);
  const selection = useView((s) => s.selection);
  const [smartDialog, setSmartDialog] = useState<Album | null>(null);

  const live = useMemo(() => photos.filter((p) => !p.deletedAt), [photos]);
  // Rendering time is the right "now" for the recent-imports count shown next to it.
  // eslint-disable-next-line react-hooks/purity
  const now = Date.now();
  const folders = useMemo(() => folderTree(photos), [photos]);
  // Counts in one pass over the catalog (per folder including its subfolders, per album).
  const counts = useMemo(() => {
    const folder = new Map<string, number>();
    const album = new Map<string, number>();
    let favorites = 0;
    for (const p of live) {
      if (p.favorite) favorites++;
      for (const id of p.albumIds) album.set(id, (album.get(id) ?? 0) + 1);
      if (!p.folder) continue;
      const parts = p.folder.split("/");
      for (let i = 1; i <= parts.length; i++) {
        const key = parts.slice(0, i).join("/");
        folder.set(key, (folder.get(key) ?? 0) + 1);
      }
    }
    return { folder, album, favorites };
  }, [live]);

  const createAlbum = async (kind: "album" | "collection") => {
    const name = window.prompt(kind === "album" ? "Album name" : "Collection name");
    if (!name?.trim()) return;
    const album: Album = { id: createId(), name: name.trim(), kind, createdAt: Date.now() };
    await saveAlbum(album);
    if (selection.length > 0 && window.confirm(`Add the ${selection.length} selected photo(s) to "${album.name}"?`)) {
      await addToAlbum(album.id, selection);
    }
  };

  const renameAlbum = async (album: Album) => {
    const name = window.prompt("New name", album.name);
    if (name?.trim()) await saveAlbum({ ...album, name: name.trim() });
  };

  return (
    <>
      <Section title="Catalog" id="sources">
        {source.kind === "workflow" && (
          <p className="flex items-center gap-2 bg-panel-3 px-3 py-1 text-xs text-text" data-testid="workflow-source">
            <Icon name="wand" size={14} />
            <span className="truncate">Workflow: {source.name}</span>
            <span className="ml-auto text-[10px] text-faint">{source.photoIds.length}</span>
          </p>
        )}
        <Row icon="image" label="All Photos" count={live.length} active={sameSource(source, { kind: "all" })} onClick={() => setSource({ kind: "all" })} />
        <Row
          icon="import"
          label="Recently Added"
          count={live.filter((p) => now - p.importedAt <= RECENT_WINDOW_MS).length}
          active={sameSource(source, { kind: "recent" })}
          onClick={() => setSource({ kind: "recent" })}
        />
        <Row icon="heart" label="Favorites" count={counts.favorites} active={sameSource(source, { kind: "favorites" })} onClick={() => setSource({ kind: "favorites" })} />
        <Row icon="trash" label="Trash" count={photos.length - live.length} active={sameSource(source, { kind: "trash" })} onClick={() => setSource({ kind: "trash" })} />
      </Section>
      <Section title="Folders" id="folders">
        {folders.length === 0 && <p className="px-2 text-xs text-faint">Folders appear after importing.</p>}
        {folders.map((folder) => {
          const depth = folder.split("/").length - 1;
          const count = counts.folder.get(folder) ?? 0;
          return (
            <Row
              key={folder}
              icon="folder"
              label={folder.split("/").pop() ?? folder}
              depth={depth}
              count={count}
              active={sameSource(source, { kind: "folder", folder })}
              onClick={() => setSource({ kind: "folder", folder })}
            />
          );
        })}
      </Section>
      <Section
        title="Albums & Collections"
        id="albums"
        actions={
          <>
            <IconButton icon="album" label="New album" onClick={() => void createAlbum("album")} />
            <IconButton icon="stack" label="New collection" onClick={() => void createAlbum("collection")} />
            <IconButton icon="smart" label="New smart collection" onClick={() => setSmartDialog({ id: createId(), name: "", kind: "smart", createdAt: Date.now(), rules: [], match: "all" })} />
          </>
        }
      >
        {albums.length === 0 && <p className="px-2 text-xs text-faint">No albums yet.</p>}
        {albums.map((album) => (
          <Row
            key={album.id}
            icon={album.kind === "smart" ? "smart" : album.kind === "collection" ? "stack" : "album"}
            label={album.name}
            count={album.kind === "smart" ? undefined : (counts.album.get(album.id) ?? 0)}
            active={sameSource(source, { kind: "album", albumId: album.id })}
            onClick={() => setSource({ kind: "album", albumId: album.id })}
            actions={
              <>
                {album.kind !== "smart" && selection.length > 0 && (
                  <IconButton icon="plus" label="Add selected photos" size={12} onClick={() => void addToAlbum(album.id, selection)} />
                )}
                <IconButton
                  icon="settings"
                  label={album.kind === "smart" ? "Edit rules" : "Rename"}
                  size={12}
                  onClick={() => (album.kind === "smart" ? setSmartDialog(album) : void renameAlbum(album))}
                />
                <IconButton
                  icon="trash"
                  label="Delete album (photos are kept)"
                  size={12}
                  onClick={() => {
                    if (!window.confirm(`Delete "${album.name}"? The photos stay in the catalog.`)) return;
                    // Viewing a deleted album would show an empty grid with nothing highlighted.
                    if (source.kind === "album" && source.albumId === album.id) setSource({ kind: "all" });
                    void deleteAlbum(album.id);
                  }}
                />
              </>
            }
          />
        ))}
      </Section>
      {smartDialog && (
        <SmartCollectionDialog
          album={smartDialog}
          onClose={() => setSmartDialog(null)}
          onSave={async (rules: SmartRule[], match, name) => {
            await saveAlbum({ ...smartDialog, rules, match, name });
            setSmartDialog(null);
          }}
        />
      )}
    </>
  );
}
