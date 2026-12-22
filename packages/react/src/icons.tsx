// Icon paths from @tabler/icons-react v3.44.0 — MIT License, © Paweł Kuna.
// Inlined so the panel's handful of glyphs do not cost consumers the whole icon dependency
// (nodeloom's proven approach); hosts render their own icons in their own tools/renderers.
import type { ReactElement } from "react";

interface IconProps {
  size?: number;
  className?: string;
}

// An icon keeps its size beside words of any length: in a flex line it is the words that give way.
const KEEPS_ITS_SIZE = { flexShrink: 0 };

function createIcon(name: string, paths: string[]) {
  function Icon({ size = 16, className }: IconProps): ReactElement {
    return (
      <svg
        aria-hidden
        className={className}
        data-icon={name}
        fill="none"
        height={size}
        stroke="currentColor"
        strokeLinecap="round"
        strokeLinejoin="round"
        strokeWidth={2}
        style={KEEPS_ITS_SIZE}
        viewBox="0 0 24 24"
        width={size}
      >
        {paths.map(d => <path key={d} d={d} />)}
      </svg>
    );
  }

  Icon.displayName = `DrawboyIcon(${name})`;

  return Icon;
}

export const IconSparkles = createIcon("sparkles", ["M16 18a2 2 0 0 1 2 2a2 2 0 0 1 2 -2a2 2 0 0 1 -2 -2a2 2 0 0 1 -2 2zm0 -12a2 2 0 0 1 2 2a2 2 0 0 1 2 -2a2 2 0 0 1 -2 -2a2 2 0 0 1 -2 2zm-7 12a6 6 0 0 1 6 -6a6 6 0 0 1 -6 -6a6 6 0 0 1 -6 6a6 6 0 0 1 6 6z"]);

export const IconArrowUp = createIcon("arrow-up", ["M12 5l0 14", "M18 11l-6 -6", "M6 11l6 -6"]);

export const IconArrowDown = createIcon("arrow-down", ["M12 5l0 14", "M18 13l-6 6", "M6 13l6 6"]);

export const IconStop = createIcon("stop", ["M5 5m0 2a2 2 0 0 1 2 -2h10a2 2 0 0 1 2 2v10a2 2 0 0 1 -2 2h-10a2 2 0 0 1 -2 -2z"]);

export const IconPlus = createIcon("plus", ["M12 5l0 14", "M5 12l14 0"]);

export const IconX = createIcon("x", ["M18 6l-12 12", "M6 6l12 12"]);

export const IconCheck = createIcon("check", ["M5 12l5 5l10 -10"]);

export const IconChevronRight = createIcon("chevron-right", ["M9 6l6 6l-6 6"]);

export const IconChevronDown = createIcon("chevron-down", ["M6 9l6 6l6 -6"]);

export const IconPhoto = createIcon("photo", [
  "M15 8h.01",
  "M3 6a3 3 0 0 1 3 -3h12a3 3 0 0 1 3 3v12a3 3 0 0 1 -3 3h-12a3 3 0 0 1 -3 -3z",
  "M3 16l5 -5c.928 -.893 2.072 -.893 3 0l5 5",
  "M14 14l1 -1c.928 -.893 2.072 -.893 3 0l3 3"
]);

export const IconAlert = createIcon("alert", [
  "M12 9v4",
  "M10.363 3.591l-8.106 13.534a1.914 1.914 0 0 0 1.636 2.871h16.214a1.914 1.914 0 0 0 1.636 -2.87l-8.106 -13.536a1.914 1.914 0 0 0 -3.274 0z",
  "M12 16h.01"
]);

export const IconShield = createIcon("shield", [
  "M12 3a12 12 0 0 0 8.5 3a12 12 0 0 1 -8.5 15a12 12 0 0 1 -8.5 -15a12 12 0 0 0 8.5 -3",
  "M12 8v4",
  "M12 16h.01"
]);

export const IconQuestion = createIcon("question", [
  "M8 9h8",
  "M8 13h6",
  "M14.5 18.5l-2.5 2.5l-3 -3h-3a3 3 0 0 1 -3 -3v-8a3 3 0 0 1 3 -3h12a3 3 0 0 1 3 3v4.5"
]);

export const IconCopy = createIcon("copy", [
  "M7 7m0 2.667a2.667 2.667 0 0 1 2.667 -2.667h8.666a2.667 2.667 0 0 1 2.667 2.667v8.666a2.667 2.667 0 0 1 -2.667 2.667h-8.666a2.667 2.667 0 0 1 -2.667 -2.667z",
  "M4.012 16.737a2.005 2.005 0 0 1 -1.012 -1.737v-10c0 -1.1 .9 -2 2 -2h10c.75 0 1.158 .385 1.5 1"
]);

export const IconRefresh = createIcon("refresh", [
  "M20 11a8.1 8.1 0 0 0 -15.5 -2m-.5 -4v4h4",
  "M4 13a8.1 8.1 0 0 0 15.5 2m.5 4v-4h-4"
]);

export const IconCompress = createIcon("compress", [
  "M5 9l4 0l0 -4",
  "M3 3l6 6",
  "M5 15l4 0l0 4",
  "M3 21l6 -6",
  "M19 9l-4 0l0 -4",
  "M15 9l6 -6",
  "M19 15l-4 0l0 4",
  "M15 15l6 6"
]);

export const IconCpu = createIcon("cpu", [
  "M5 5m0 1a1 1 0 0 1 1 -1h12a1 1 0 0 1 1 1v12a1 1 0 0 1 -1 1h-12a1 1 0 0 1 -1 -1z",
  "M9 9h6v6h-6z",
  "M3 10h2",
  "M3 14h2",
  "M10 3v2",
  "M14 3v2",
  "M21 10h-2",
  "M21 14h-2",
  "M14 21v-2",
  "M10 21v-2"
]);

export const IconCircleCheck = createIcon("circle-check", [
  "M12 12m-9 0a9 9 0 1 0 18 0a9 9 0 1 0 -18 0",
  "M9 12l2 2l4 -4"
]);

export const IconCircleMinus = createIcon("circle-minus", [
  "M12 12m-9 0a9 9 0 1 0 18 0a9 9 0 1 0 -18 0",
  "M9 12l6 0"
]);

export const IconCircleX = createIcon("circle-x", [
  "M12 12m-9 0a9 9 0 1 0 18 0a9 9 0 1 0 -18 0",
  "M10 10l4 4m0 -4l-4 4"
]);

export const IconCircleSlash = createIcon("circle-slash", [
  "M12 12m-9 0a9 9 0 1 0 18 0a9 9 0 1 0 -18 0",
  "M5.7 5.7l12.6 12.6"
]);

export const IconCircleQuestion = createIcon("circle-question", [
  "M12 12m-9 0a9 9 0 1 0 18 0a9 9 0 1 0 -18 0",
  "M12 16v.01",
  "M12 13a2 2 0 0 0 .914 -3.782a1.98 1.98 0 0 0 -2.414 .483"
]);

export const IconHistory = createIcon("history", [
  "M12 8l0 4l2 2",
  "M3.05 11a9 9 0 1 1 .5 4m-.5 5v-5h5"
]);

export const IconTrash = createIcon("trash", [
  "M4 7l16 0",
  "M10 11l0 6",
  "M14 11l0 6",
  "M5 7l1 12a2 2 0 0 0 2 2h8a2 2 0 0 0 2 -2l1 -12",
  "M9 7v-3a1 1 0 0 1 1 -1h4a1 1 0 0 1 1 1v3"
]);

export const IconZoomIn = createIcon("zoom-in", [
  "M3 10a7 7 0 1 0 14 0a7 7 0 1 0 -14 0",
  "M7 10l6 0",
  "M10 7l0 6",
  "M21 21l-6 -6"
]);

export const IconZoomOut = createIcon("zoom-out", [
  "M3 10a7 7 0 1 0 14 0a7 7 0 1 0 -14 0",
  "M7 10l6 0",
  "M21 21l-6 -6"
]);

export const IconCode = createIcon("code", [
  "M7 8l-4 4l4 4",
  "M17 8l4 4l-4 4",
  "M14 4l-4 16"
]);

export const IconEye = createIcon("eye", [
  "M10 12a2 2 0 1 0 4 0a2 2 0 0 0 -4 0",
  "M21 12c-2.4 4 -5.4 6 -9 6c-3.6 0 -6.6 -2 -9 -6c2.4 -4 5.4 -6 9 -6c3.6 0 6.6 2 9 6"
]);

export const IconFitView = createIcon("fit-view", [
  "M12 12m-1 0a1 1 0 1 0 2 0a1 1 0 1 0 -2 0",
  "M4 8v-2a2 2 0 0 1 2 -2h2",
  "M4 16v2a2 2 0 0 0 2 2h2",
  "M16 4h2a2 2 0 0 1 2 2v2",
  "M16 20h2a2 2 0 0 0 2 -2v-2"
]);

export const IconBrain = createIcon("brain", [
  "M15.5 13a3.5 3.5 0 0 0 -3.5 3.5v1a3.5 3.5 0 0 0 7 0v-1.8",
  "M8.5 13a3.5 3.5 0 0 1 3.5 3.5v1a3.5 3.5 0 0 1 -7 0v-1.8",
  "M17.5 16a3.5 3.5 0 0 0 0 -7h-.5",
  "M19 9.3v-2.8a3.5 3.5 0 0 0 -7 0",
  "M6.5 16a3.5 3.5 0 0 1 0 -7h.5",
  "M5 9.3v-2.8a3.5 3.5 0 0 1 7 0v10"
]);

export const IconTool = createIcon("tool", ["M7 10h3v-3l-3.5 -3.5a6 6 0 0 1 8 8l6 6a2 2 0 0 1 -3 3l-6 -6a6 6 0 0 1 -8 -8l3.5 3.5"]);

export const IconBookmark = createIcon("bookmark", ["M18 7v14l-6 -4l-6 4v-14a4 4 0 0 1 4 -4h4a4 4 0 0 1 4 4"]);

export const IconBookmarkOff = createIcon("bookmark-off", [
  "M7.708 3.721a3.982 3.982 0 0 1 2.292 -.721h4a4 4 0 0 1 4 4v7m0 4v3l-6 -4l-6 4v-14c0 -.308 .035 -.609 .1 -.897",
  "M3 3l18 18"
]);

export const IconPackage = createIcon("package", [
  "M12 3l8 4.5l0 9l-8 4.5l-8 -4.5l0 -9l8 -4.5",
  "M12 12l8 -4.5",
  "M12 12l0 9",
  "M12 12l-8 -4.5",
  "M16 5.25l-8 4.5"
]);

export const IconWorld = createIcon("world", [
  "M12 12m-9 0a9 9 0 1 0 18 0a9 9 0 1 0 -18 0",
  "M3.6 9h16.8",
  "M3.6 15h16.8",
  "M11.5 3a17 17 0 0 0 0 18",
  "M12.5 3a17 17 0 0 1 0 18"
]);

export const IconClock = createIcon("clock", ["M3 12a9 9 0 1 0 18 0a9 9 0 0 0 -18 0", "M12 7v5l3 3"]);

export const IconPlayerPlay = createIcon("player-play", ["M7 4v16l13 -8l-13 -8"]);

export const IconPhotoOff = createIcon("photo-off", [
  "M15 8h.01",
  "M7 3h11a3 3 0 0 1 3 3v11m-.856 3.099a2.991 2.991 0 0 1 -2.144 .901h-12a3 3 0 0 1 -3 -3v-12c0 -.845 .349 -1.608 .91 -2.153",
  "M3 16l5 -5c.928 -.893 2.072 -.893 3 0l5 5",
  "M16.33 12.338c.574 -.054 1.155 .166 1.67 .662l3 3",
  "M3 3l18 18"
]);

export const IconExternalLink = createIcon("external-link", [
  "M12 6h-6a2 2 0 0 0 -2 2v10a2 2 0 0 0 2 2h10a2 2 0 0 0 2 -2v-6",
  "M11 13l9 -9",
  "M15 4h5v5"
]);
