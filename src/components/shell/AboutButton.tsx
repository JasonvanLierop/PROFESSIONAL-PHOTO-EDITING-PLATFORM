"use client";

import { useState } from "react";
import { isLocalBuild } from "@/lib/buildTarget";
import { Button, IconButton } from "../ui/Button";
import { Dialog } from "../ui/Dialog";

/**
 * Opens the third-party notices of the installable app, whose Rust core links code that requires
 * them (LibRaw, the IJG-derived JPEG encoder, libwebp). Not shown in the web build, which contains
 * none of them.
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
          <li>
            WebP images are encoded with libwebp, Copyright © 2010, Google Inc. All rights reserved.
            <details className="mt-1">
              <summary className="cursor-pointer text-faint">libwebp licence (BSD-3-Clause)</summary>
              <pre className="mt-1 whitespace-pre-wrap font-sans text-[10px] text-faint">{LIBWEBP_LICENSE}</pre>
            </details>
          </li>
          <li>The app also contains open-source software under the MIT, Apache-2.0, BSD and ISC licences, among it Tauri, Next.js, React, wgpu and MediaPipe.</li>
        </ul>
      </div>
    </Dialog>
  );
}

/** libwebp's licence (its COPYING file), which binary distributions must reproduce. */
const LIBWEBP_LICENSE = `Redistribution and use in source and binary forms, with or without modification, are permitted provided that the following conditions are met:

* Redistributions of source code must retain the above copyright notice, this list of conditions and the following disclaimer.

* Redistributions in binary form must reproduce the above copyright notice, this list of conditions and the following disclaimer in the documentation and/or other materials provided with the distribution.

* Neither the name of Google nor the names of its contributors may be used to endorse or promote products derived from this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.`;
