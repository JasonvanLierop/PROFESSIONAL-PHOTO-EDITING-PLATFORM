"use client";

import { useState } from "react";
import { isLocalBuild } from "@/lib/buildTarget";
import { Button, IconButton } from "../ui/Button";
import { Dialog } from "../ui/Dialog";

/**
 * Opens the third-party notices of the installable app, whose Rust core links code that requires
 * them (LibRaw, the IJG-derived JPEG encoder). Not shown in the web build, which contains neither.
 */
export function AboutButton() {
  const [open, setOpen] = useState(false);
  if (!isLocalBuild()) return null;
  return (
    <>
      <IconButton icon="document" label="About and licences" onClick={() => setOpen(true)} data-testid="open-about" />
      {open && <AboutDialog onClose={() => setOpen(false)} />}
    </>
  );
}

function AboutDialog({ onClose }: { onClose(): void }) {
  return (
    <Dialog
      title="About"
      onClose={onClose}
      footer={
        <Button variant="primary" onClick={onClose}>
          Done
        </Button>
      }
    >
      <div className="space-y-3 text-xs leading-relaxed" data-testid="third-party-notices">
        <p>Photo Editing Platform runs entirely on this device.</p>
        <h3 className="text-[10px] font-semibold uppercase tracking-wider text-faint">Third-party notices</h3>
        <ul className="list-disc space-y-2 pl-4">
          <li>This software is based in part on the work of the Independent JPEG Group.</li>
          <li>
            RAW files are decoded with LibRaw, Copyright © 2008–2026 LibRaw LLC, used under the Common Development and
            Distribution License (CDDL) 1.0. Its source code is available at github.com/LibRaw/LibRaw (commit 81b02b2d).
          </li>
          <li>The app also contains open-source software under the MIT, Apache-2.0, BSD and ISC licences, among it Tauri, Next.js, React, wgpu and MediaPipe.</li>
        </ul>
      </div>
    </Dialog>
  );
}
