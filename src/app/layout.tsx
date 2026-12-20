import type { Metadata, Viewport } from "next";
import "./globals.css";

export const metadata: Metadata = {
  title: "Photo Editing Platform",
  description: "Professional RAW development, Lightroom preset compatibility and custom workflows.",
  applicationName: "Photo Editing Platform",
  icons: { icon: "/icon-192.png", apple: "/apple-touch-icon.png" },
};

export const viewport: Viewport = {
  themeColor: "#161617",
  width: "device-width",
  initialScale: 1,
  viewportFit: "cover",
  // The on-screen keyboard overlays the page instead of shrinking it, so focusing a field on a touch
  // screen cannot drop the height under the phone layout's limit and swap the layout under the field.
  interactiveWidget: "resizes-visual",
};

export default function RootLayout({ children }: LayoutProps<"/">) {
  return (
    <html lang="en" className="h-full">
      <body className="h-full overflow-hidden select-none">{children}</body>
    </html>
  );
}
