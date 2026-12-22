// The enlarged mermaid preview: a headerless, full-bleed pan/zoom canvas (purser's proven
// canvas restyled on drawboy tokens). Opens fitted to the container; the left mouse button
// pans, and the floating bottom-left toolbar zooms around the canvas center or fits it back.
// The close affordance floats top-right — a Modal header would only push the canvas down.

import type { PointerEvent } from "react";

import { ActionIcon, Modal, Text, Tooltip } from "@mantine/core";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { useAssistantLocale } from "../context";
import { IconFitView, IconX, IconZoomIn, IconZoomOut } from "../icons";
import { dialogEscape } from "./escape";

const SCALE_MIN = 0.15;
const SCALE_MAX = 6;
const ZOOM_STEP = 1.25;

/**
 * Breathing margin (px) kept around the diagram when fitting to the container.
 */
const FIT_PADDING = 48;

/**
 * Canvas view: scale is the zoom factor; x/y translate the content's top-left corner in canvas
 * coordinates.
 */
interface ViewState {
  scale: number;
  x: number;
  y: number;
}

export function MermaidPreview({
  svg,
  opened,
  onClose
}: {
  svg: string;
  opened: boolean;
  onClose: () => void;
}) {
  const locale = useAssistantLocale();
  const canvasRef = useRef<HTMLDivElement>(null);
  const [view, setView] = useState<ViewState>({
    scale: 1,
    x: 0,
    y: 0
  });
  const [panning, setPanning] = useState(false);
  const panRef = useRef<{
    pointerId: number;
    startX: number;
    startY: number;
    originX: number;
    originY: number;
  } | null>(null);

  // The diagram's natural size (mermaid's viewBox is 1:1 px); zoom and fit use it as the
  // baseline.
  const natural = useMemo(() => {
    const parsed = new DOMParser().parseFromString(svg, "image/svg+xml");
    const viewBox = parsed.documentElement
      .getAttribute("viewBox")
      ?.split(/[\s,]+/)
      .map(Number);

    return viewBox?.length === 4 && viewBox[2]! > 0 && viewBox[3]! > 0
      ? { width: viewBox[2]!, height: viewBox[3]! }
      : { width: 720, height: 480 };
  }, [svg]);

  const centerAt = useCallback((scale: number) => {
    const canvas = canvasRef.current;

    if (!canvas) {
      return;
    }

    setView({
      scale,
      x: (canvas.clientWidth - natural.width * scale) / 2,
      y: (canvas.clientHeight - natural.height * scale) / 2
    });
  }, [natural]);

  const fitToCanvas = useCallback(() => {
    const canvas = canvasRef.current;

    if (!canvas) {
      return;
    }

    const contained = Math.min(
      (canvas.clientWidth - FIT_PADDING) / natural.width,
      (canvas.clientHeight - FIT_PADDING) / natural.height
    );

    centerAt(Math.min(SCALE_MAX, Math.max(SCALE_MIN, contained)));
  }, [centerAt, natural]);

  // Fit on open: measure on the frame after the Modal content mounts.
  useEffect(() => {
    if (!opened) {
      return;
    }

    const frame = requestAnimationFrame(fitToCanvas);

    return () => cancelAnimationFrame(frame);
  }, [opened, fitToCanvas]);

  const zoomBy = (factor: number) => {
    const canvas = canvasRef.current;

    if (!canvas) {
      return;
    }

    const centerX = canvas.clientWidth / 2;
    const centerY = canvas.clientHeight / 2;

    setView(previous => {
      const scale = Math.min(SCALE_MAX, Math.max(SCALE_MIN, previous.scale * factor));

      // Zoom around the canvas center: the diagram point at the center stays put.
      return {
        scale,
        x: centerX - ((centerX - previous.x) / previous.scale) * scale,
        y: centerY - ((centerY - previous.y) / previous.scale) * scale
      };
    });
  };

  const endPan = (event: PointerEvent<HTMLDivElement>) => {
    if (panRef.current?.pointerId !== event.pointerId) {
      return;
    }

    panRef.current = null;
    setPanning(false);
  };

  return (
    <Modal
      centered
      opened={opened}
      padding={0}
      size="92%"
      withCloseButton={false}
      onClose={onClose}
      {...dialogEscape(onClose)}
    >
      <div
        ref={canvasRef}
        aria-label={locale.mermaidPreviewTitle}
        className="drawboy-mermaid-canvas"
        data-panning={panning || undefined}
        onPointerCancel={endPan}
        onPointerDown={event => {
          if (event.button !== 0) {
            return;
          }

          event.currentTarget.setPointerCapture(event.pointerId);
          panRef.current = {
            pointerId: event.pointerId,
            startX: event.clientX,
            startY: event.clientY,
            originX: view.x,
            originY: view.y
          };
          setPanning(true);
        }}
        onPointerMove={event => {
          const pan = panRef.current;

          if (!pan || pan.pointerId !== event.pointerId) {
            return;
          }

          setView(previous => {
            return {
              ...previous,
              x: pan.originX + event.clientX - pan.startX,
              y: pan.originY + event.clientY - pan.startY
            };
          });
        }}
        onPointerUp={endPan}
      >
        <div
          className="drawboy-mermaid-canvas-content"
          // eslint-disable-next-line react-dom/no-dangerously-set-innerhtml, @typescript-eslint/naming-convention -- mermaid emits locally generated, sanitized SVG (securityLevel: strict); __html is React's fixed key.
          dangerouslySetInnerHTML={{ __html: svg }}
          // Pan/zoom are runtime dynamic values; inline style is the only place for them.
          style={{
            width: natural.width,
            height: natural.height,
            transform: `translate(${view.x}px, ${view.y}px) scale(${view.scale})`
          }}
        />

        <ActionIcon
          aria-label={locale.mermaidClosePreview}
          className="drawboy-mermaid-close"
          size="lg"
          variant="default"
          onClick={onClose}
          onPointerDown={event => event.stopPropagation()}
        >
          <IconX size={18} />
        </ActionIcon>

        {/* The toolbar is clickable; stop pointer events so they never start a canvas pan. */}
        <div className="drawboy-mermaid-toolbar" onPointerDown={event => event.stopPropagation()}>
          <Tooltip label={locale.mermaidZoomOut}>
            <ActionIcon
              aria-label={locale.mermaidZoomOut}
              variant="subtle"
              onClick={() => zoomBy(1 / ZOOM_STEP)}
            >
              <IconZoomOut size={16} />
            </ActionIcon>
          </Tooltip>

          <Text c="dimmed" className="drawboy-mermaid-scale" size="xs">
            {Math.round(view.scale * 100)}
            %
          </Text>

          <Tooltip label={locale.mermaidZoomIn}>
            <ActionIcon
              aria-label={locale.mermaidZoomIn}
              variant="subtle"
              onClick={() => zoomBy(ZOOM_STEP)}
            >
              <IconZoomIn size={16} />
            </ActionIcon>
          </Tooltip>

          <div className="drawboy-mermaid-toolbar-rule" />

          <Tooltip label={locale.mermaidZoomFit}>
            <ActionIcon
              aria-label={locale.mermaidZoomFit}
              variant="subtle"
              onClick={fitToCanvas}
            >
              <IconFitView size={16} />
            </ActionIcon>
          </Tooltip>
        </div>
      </div>
    </Modal>
  );
}
