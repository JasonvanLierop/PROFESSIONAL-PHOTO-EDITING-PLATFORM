"use client";

import { useSyncExternalStore } from "react";

/** Subscribes to a CSS media query. Returns false during server rendering. */
export function useMediaQuery(query: string): boolean {
  return useSyncExternalStore(
    (onChange) => {
      const list = window.matchMedia(query);
      list.addEventListener("change", onChange);
      return () => list.removeEventListener("change", onChange);
    },
    () => window.matchMedia(query).matches,
    () => false,
  );
}

/**
 * Phones and small tablets in portrait use the mobile layout, and so does a phone turned on its
 * side: a touch screen less than 500 px high has no room for the desktop panels.
 */
export const MOBILE_QUERY = "(max-width: 767px), (pointer: coarse) and (max-height: 499px)";
