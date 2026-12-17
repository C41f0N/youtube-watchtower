import {
  forwardRef,
  useEffect,
  useImperativeHandle,
  useRef,
  useState,
  type MouseEvent as ReactMouseEvent,
} from "react";
import Sigma from "sigma";
import { Loader2 } from "lucide-react";
import {
  applyLayoutResult,
  buildLayoutRequest,
  type GraphModel,
  type LayoutResult,
  type VisibilityResult,
} from "../lib/graph";

export type GraphCanvasHandle = {
  fit: () => void;
  reheat: () => void;
  focusNode: (nodeId: string) => void;
};

type Props = {
  model: GraphModel;
  visibility: VisibilityResult;
  selectedNodeId: string | null;
  onSelectNode: (nodeId: string | null) => void;
  onLayoutBusy?: (busy: boolean) => void;
};

type HoverState = { nodeId: string; x: number; y: number } | null;

function fitView(sigma: Sigma): void {
  const camera = sigma.getCamera();
  camera.cancelAnimation();
  camera.setState({ x: 0.5, y: 0.5, angle: 0, ratio: 1 });
}

function Tooltip({
  model,
  nodeId,
  x,
  y,
  containerWidth,
}: {
  model: GraphModel;
  nodeId: string;
  x: number;
  y: number;
  containerWidth: number;
}) {
  const attrs = model.graph.getNodeAttributes(nodeId) as Record<string, unknown>;
  const kind = attrs.kind as string;
  const left = Math.max(8, Math.min(x + 16, Math.max(8, containerWidth - 292)));
  const top = Math.max(8, y + 14);
  const title =
    (attrs.fullLabel as string) ?? (attrs.label as string);
  const channelVideos =
    kind === "channel" && attrs.channelKey
      ? model.videosByChannel.get(attrs.channelKey as string)?.length
      : undefined;

  return (
    <div
      className="pointer-events-none absolute z-20 w-72 rounded-lg border border-white/12
                 bg-ink-950/95 p-3 text-xs shadow-2xl backdrop-blur"
      style={{ left, top }}
    >
      <p className="line-clamp-3 text-[12px] leading-snug font-medium text-neutral-100">
        {title}
      </p>
      {kind === "seed" && (
        <>
          <p className="mt-1 font-mono text-[10px] break-all text-neutral-500">
            {attrs.seedValue as string}
          </p>
          <div className="mt-2 flex flex-wrap gap-x-2 gap-y-1 text-[10px] text-neutral-500">
            <span>{attrs.seedKind as string} seed</span>
            <span>{attrs.seedRoots as number} root videos</span>
            {attrs.channelOnly ? <span>channel only</span> : null}
          </div>
        </>
      )}
      {kind === "channel" && (
        <>
          <div className="mt-2 flex flex-wrap gap-x-2 gap-y-1 text-[10px] text-neutral-500">
            <span>{channelVideos ?? 0} videos</span>
            {Boolean(attrs.mixedSeeds) && (
              <span className="text-accent/90">mixed seed territory</span>
            )}
          </div>
          <p className="mt-2 text-[10px] text-neutral-600">
            click to inspect channel videos
          </p>
        </>
      )}
    </div>
  );
}

const GraphCanvas = forwardRef<GraphCanvasHandle, Props>(function GraphCanvas(
  { model, visibility, selectedNodeId, onSelectNode, onLayoutBusy },
  ref,
) {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const sigmaRef = useRef<Sigma | null>(null);
  const workerRef = useRef<Worker | null>(null);
  const visibilityRef = useRef(visibility);
  const selectedRef = useRef(selectedNodeId);
  const selectRef = useRef(onSelectNode);
  const onLayoutBusyRef = useRef(onLayoutBusy);
  const hoveredRef = useRef<string | null>(null);
  const reheatRef = useRef<() => void>(() => {});
  const busyRef = useRef(false);
  const [hover, setHover] = useState<HoverState>(null);
  const [containerWidth, setContainerWidth] = useState(0);
  const [localBusy, setLocalBusy] = useState(false);

  visibilityRef.current = visibility;
  selectedRef.current = selectedNodeId;
  selectRef.current = onSelectNode;
  onLayoutBusyRef.current = onLayoutBusy;

  const setBusy = (busy: boolean) => {
    busyRef.current = busy;
    setLocalBusy(busy);
    onLayoutBusyRef.current?.(busy);
  };

  useEffect(() => {
    const container = containerRef.current;
    if (!container) return;
    setContainerWidth(container.clientWidth);
    setHover(null);

    const sigma = new Sigma(model.graph, container, {
      settings: {
        // The graph mounts after an async fetch. On some browsers the effect
        // can run before the panel has its final box, so let Sigma start at
        // 1x1 and resize when the observer reports real dimensions.
        allowInvalidContainer: true,
        renderLabels: true,
        renderEdgeLabels: false,
        labelRenderedSizeThreshold: 13,
        minCameraRatio: 0.03,
        maxCameraRatio: 80,
        hideEdgesOnMove: false,
        enableCameraRotation: false,
        enableCameraPanning: true,
        enableCameraZooming: true,
      },
      nodeReducer: (node, data) => {
        const current = visibilityRef.current;
        if (current.hiddenNodes.has(node)) {
          return { ...data, visibility: "hidden" as const };
        }
        const attrs = model.graph.getNodeAttributes(node) as Record<string, unknown>;
        const kind = attrs.kind as string;
        let opacity = 1;
        let size = data.size;
        const active = current.activePair;
        if (active) {
          const isPairSeed =
            kind === "seed" &&
            (attrs.seedId === active.a || attrs.seedId === active.b);
          const shared = current.highlightNodes.has(node);
          if (isPairSeed || shared) {
            opacity = 1;
            if (shared) size = Math.max(size * 1.35, size + 2);
          } else {
            opacity = 0.1;
          }
        }
        const hovered = hoveredRef.current === node;
        if (selectedRef.current === node || hovered) {
          size = Math.max(size * 1.35, size + 2);
        }
        const labelVisibility =
          kind === "seed" || selectedRef.current === node || hovered
            ? ("visible" as const)
            : data.labelVisibility;
        return {
          ...data,
          visibility: "visible" as const,
          opacity,
          size,
          labelColor:
            selectedRef.current === node || hovered ? "#ffffff" : "#e2e8f0",
          labelVisibility,
        };
      },
      edgeReducer: (edge, data, attrs) => {
        const current = visibilityRef.current;
        if (current.hiddenEdges.has(edge)) {
          return { ...data, visibility: "hidden" as const };
        }
        const edgeAttrs = attrs as Record<string, unknown>;
        const kind = edgeAttrs.kind as string;
        const active = current.activePair;
        if (kind === "seedlink") {
          if (active) {
            if (edgeAttrs.pairKey !== active.key) {
              return { ...data, opacity: 0.14, size: 0.8 };
            }
            return { ...data, color: "#f8fafc", opacity: 1, size: 2.2 };
          }
          return { ...data, color: "#cbd5e1", opacity: 0.9, size: 1.15 };
        }
        if (kind === "root") {
          return { ...data, opacity: active ? 0.35 : 0.95 };
        }
        return { ...data, opacity: active ? 0.2 : 1 };
      },
    });
    sigmaRef.current = sigma;
    fitView(sigma);

    const handleEnterNode = ({
      node,
      event,
    }: {
      node: string;
      event: { original: MouseEvent | TouchEvent };
    }) => {
      hoveredRef.current = node;
      sigma.refresh();
      const original = event.original;
      const rect = container.getBoundingClientRect();
      if ("clientX" in original) {
        setHover({
          nodeId: node,
          x: original.clientX - rect.left,
          y: original.clientY - rect.top,
        });
      }
    };
    const handleLeaveNode = () => {
      hoveredRef.current = null;
      sigma.refresh();
      setHover(null);
    };
    const handleClickNode = ({ node }: { node: string }) => {
      selectRef.current(node);
    };
    const handleClickStage = () => {
      selectRef.current(null);
    };
    sigma.on("enterNode", handleEnterNode);
    sigma.on("leaveNode", handleLeaveNode);
    sigma.on("clickNode", handleClickNode);
    sigma.on("clickStage", handleClickStage);

    const resizeObserver = new ResizeObserver((entries) => {
      const entry = entries[0];
      if (entry) setContainerWidth(Math.round(entry.contentRect.width));
      if (!container.isConnected || container.clientWidth === 0 || container.clientHeight === 0) {
        return;
      }
      sigma.resize();
    });
    resizeObserver.observe(container);

    const worker = new Worker(
      new URL("../workers/graphLayout.worker.ts", import.meta.url),
      { type: "module" },
    );
    workerRef.current = worker;
    const request = buildLayoutRequest(model);
    let disposed = false;
    if (request.components.length > 0) {
      setBusy(true);
      worker.onmessage = (event: MessageEvent<LayoutResult>) => {
        if (disposed) return;
        applyLayoutResult(model, event.data);
        sigma.refresh();
        fitView(sigma);
        setBusy(false);
      };
      worker.onerror = () => {
        if (disposed) return;
        setBusy(false);
      };
      worker.postMessage(request);
    }

    reheatRef.current = () => {
      if (busyRef.current || disposed) return;
      const next = buildLayoutRequest(model, 34);
      if (next.components.length === 0) return;
      setBusy(true);
      worker.postMessage(next);
    };

    return () => {
      disposed = true;
      reheatRef.current = () => {};
      resizeObserver.disconnect();
      worker.onmessage = null;
      worker.onerror = null;
      worker.terminate();
      workerRef.current = null;
      sigma.off("enterNode", handleEnterNode);
      sigma.off("leaveNode", handleLeaveNode);
      sigma.off("clickNode", handleClickNode);
      sigma.off("clickStage", handleClickStage);
      sigma.kill();
      sigmaRef.current = null;
      if (busyRef.current) setBusy(false);
    };
  }, [model]);

  useEffect(() => {
    sigmaRef.current?.refresh();
  }, [visibility]);

  useEffect(() => {
    sigmaRef.current?.refresh();
  }, [selectedNodeId]);

  useImperativeHandle(
    ref,
    () => ({
      fit: () => {
        const sigma = sigmaRef.current;
        if (sigma) fitView(sigma);
      },
      reheat: () => reheatRef.current(),
      focusNode: (nodeId: string) => {
        const sigma = sigmaRef.current;
        if (!sigma || !model.graph.hasNode(nodeId)) return;
        const x = model.graph.getNodeAttribute(nodeId, "x") as number;
        const y = model.graph.getNodeAttribute(nodeId, "y") as number;
        const normalized = sigma.getNormalizationFunction()({ x, y });
        void sigma
          .getCamera()
          .animate(
            {
              x: normalized.x,
              y: normalized.y,
              ratio: Math.min(0.35, sigma.getCamera().ratio),
            },
            { duration: 450 },
          )
          .catch(() => {});
      },
    }),
    [model],
  );

  const handleMouseMove = (event: ReactMouseEvent<HTMLDivElement>) => {
    if (!hover) return;
    const rect = event.currentTarget.getBoundingClientRect();
    setHover({
      ...hover,
      x: event.clientX - rect.left,
      y: event.clientY - rect.top,
    });
  };

  return (
    <div className="relative h-full w-full" onMouseMove={handleMouseMove}>
      <div ref={containerRef} className="h-full w-full" />
      <div className="pointer-events-none absolute top-3 left-3 z-10 flex items-center gap-1.5 rounded-full border border-white/10 bg-ink-950/80 px-2.5 py-1 font-mono text-[10px] text-neutral-500 backdrop-blur">
        channel collapse
        <span className="text-neutral-700">·</span>
        <span>scroll to zoom · drag to pan</span>
      </div>
      {localBusy && (
        <div className="pointer-events-none absolute bottom-3 left-3 z-10 flex items-center gap-1.5 rounded-full border border-white/10 bg-ink-950/85 px-2.5 py-1 text-[10px] text-accent backdrop-blur">
          <Loader2 className="size-3 animate-spin" /> settling layout…
        </div>
      )}
      {hover && (
        <Tooltip
          model={model}
          nodeId={hover.nodeId}
          x={hover.x}
          y={hover.y}
          containerWidth={containerWidth}
        />
      )}
    </div>
  );
});

export default GraphCanvas;
