"use client";

import { createContext, useContext, type ReactNode } from "react";
import { useSection } from "@/state/panelStore";
import { Icon } from "./Icon";

/** Which layout the sections belong to; the mobile shell provides "mobile". */
export const SectionScope = createContext<"desktop" | "mobile">("desktop");

/**
 * Collapsible panel section with a header row (Lightroom-style). Its expanded state is kept
 * per `id` in the panel store; sections pinned by the workspace cannot be collapsed.
 */
export function Section({
  id,
  title,
  actions,
  children,
  testId,
}: {
  id: string;
  title: string;
  actions?: ReactNode;
  children: ReactNode;
  testId?: string;
}) {
  const [open, toggle, pinned] = useSection(id, useContext(SectionScope));
  return (
    <section className="border-b border-line" data-testid={testId} data-section={id}>
      <div className="flex h-8 items-center gap-1 pl-2 pr-1 pointer-coarse:h-11">
        <button
          type="button"
          className="flex flex-1 items-center gap-1.5 self-stretch text-left text-xs font-semibold uppercase tracking-wider text-dim hover:text-text disabled:hover:text-dim"
          onClick={toggle}
          aria-expanded={open}
          disabled={pinned}
          title={pinned ? "Pinned by the workspace" : undefined}
        >
          <Icon name={open ? "chevronDown" : "chevronRight"} size={12} />
          {title}
          {pinned && <span className="ml-1 rounded bg-panel-3 px-1 text-[9px] font-normal normal-case tracking-normal text-faint">pinned</span>}
        </button>
        {actions}
      </div>
      {open && <div className="px-3 pb-3">{children}</div>}
    </section>
  );
}
