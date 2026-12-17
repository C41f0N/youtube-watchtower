import Graph from "graphology";
import type {
  GraphData,
  GraphNode,
  GraphSeed,
  GraphSeedLink,
  GraphState,
} from "./types";

export const GRAPH_STATES: GraphState[] = [
  "expanded",
  "queued",
  "rejected",
  "untracked",
];

export const STATE_LABELS: Record<GraphState, string> = {
  expanded: "expanded",
  queued: "queued",
  rejected: "rejected",
  untracked: "untracked",
};

export const SEED_COLORS = [
  "#22d3ee",
  "#a78bfa",
  "#34d399",
  "#fbbf24",
  "#fb7185",
  "#60a5fa",
  "#f472b6",
  "#f97316",
  "#84cc16",
  "#2dd4bf",
  "#e879f9",
  "#facc15",
];

export const UNTRACKED_COLOR = "#64748b";

export type GraphMode = "videos" | "hubs" | "channels";

export type Rect = { x: number; y: number; width: number; height: number };

export type PairRef = { key: string; a: string; b: string };

export type LayoutEdge = { source: string; target: string; weight: number };

export type LayoutComponent = {
  id: number;
  nodeIds: string[];
  edges: LayoutEdge[];
  tile: Rect;
  iterations: number;
};

export type LayoutRequestComponent = {
  id: number;
  nodes: Array<{ id: string; x: number; y: number }>;
  edges: LayoutEdge[];
  iterations: number;
};

export type LayoutRequest = {
  components: LayoutRequestComponent[];
};

export type LayoutResult = {
  positions: Record<string, { x: number; y: number }>;
};

export type GraphModel = {
  graph: Graph;
  data: GraphData;
  mode: GraphMode;
  seedIndex: Map<string, number>;
  seedColors: Map<string, string>;
  seedById: Map<string, GraphSeed>;
  videoById: Map<string, GraphNode>;
  videosByChannel: Map<string, GraphNode[]>;
  channelLabels: Map<string, string>;
  isolatedVideos: Set<string>;
  seedVideoCounts: Map<string, number>;
  seedLinksByKey: Map<string, GraphSeedLink & { key: string; edgeKey: string }>;
  pairVideos: Map<string, Set<string>>;
  layoutComponents: LayoutComponent[];
};

export type VisibilityOptions = {
  hiddenSeeds: Set<string>;
  hiddenStates: Set<GraphState>;
  hideIsolated: boolean;
  showSeedLinks: boolean;
  activePairKey: string | null;
};

export type VisiblePairStat = {
  key: string;
  a: string;
  b: string;
  shared: number;
  visibleShared: number;
  edgeKey: string;
};

export type VisibilityResult = {
  hiddenNodes: Set<string>;
  hiddenEdges: Set<string>;
  visibleVideoIds: Set<string>;
  visibleSeedIds: Set<string>;
  visibleChannelKeys: Set<string>;
  visibleVideoCount: number;
  visibleNodeCount: number;
  visibleEdgeCount: number;
  pairStats: VisiblePairStat[];
  activePair: PairRef | null;
  highlightNodes: Set<string>;
};

export function pairKey(a: string, b: string): string {
  return a < b ? `${a}|${b}` : `${b}|${a}`;
}

export function seedNodeId(seedId: string): string {
  return `seed:${seedId}`;
}

export function channelNodeId(channelKey: string): string {
  return `channel:${channelKey}`;
}

export function isIsolatedVideo(
  videoId: string,
  edges: GraphData["edges"],
  connected: Set<string>,
): boolean {
  return !connected.has(videoId) && edges.length >= 0;
}

export function truncateLabel(text: string, max: number): string {
  // Operate on code points so an emoji/surrogate pair is never split in half,
  // and replace any already-broken lone surrogate with U+FFFD.
  const chars = Array.from(text, (ch) => {
    const code = ch.codePointAt(0) ?? 0;
    return code >= 0xd800 && code <= 0xdfff ? "\ufffd" : ch;
  });
  if (chars.length <= max) return chars.join("");
  return `${chars.slice(0, max - 1).join("")}…`;
}

function truncate(text: string, max: number): string {
  return truncateLabel(text, max);
}

function channelLabelsFrom(data: GraphData): Map<string, string> {
  const counts = new Map<string, Map<string, number>>();
  for (const node of data.nodes) {
    let byTitle = counts.get(node.channel_key);
    if (!byTitle) {
      byTitle = new Map();
      counts.set(node.channel_key, byTitle);
    }
    byTitle.set(node.channel_title, (byTitle.get(node.channel_title) ?? 0) + 1);
  }
  const labels = new Map<string, string>();
  for (const [key, byTitle] of counts) {
    let best = "unknown channel";
    let bestCount = -1;
    for (const [title, count] of byTitle) {
      if (count > bestCount || (count === bestCount && title < best)) {
        best = title;
        bestCount = count;
      }
    }
    labels.set(key, best);
  }
  return labels;
}

function pairVideosFrom(
  data: GraphData,
  links: Array<GraphSeedLink & { key: string }>,
): Map<string, Set<string>> {
  const out = new Map<string, Set<string>>();
  for (const link of links) {
    const shared = new Set<string>();
    for (const node of data.nodes) {
      if (
        node.reach_seed_ids.includes(link.a) &&
        node.reach_seed_ids.includes(link.b)
      ) {
        shared.add(node.id);
      }
    }
    out.set(link.key, shared);
  }
  return out;
}

export function buildGraphModel(data: GraphData, mode: GraphMode): GraphModel {
  const seedIndex = new Map<string, number>();
  const seedColors = new Map<string, string>();
  const seedById = new Map<string, GraphSeed>();
  data.seeds.forEach((seed, index) => {
    seedIndex.set(seed.id, index);
    seedColors.set(seed.id, SEED_COLORS[index % SEED_COLORS.length]);
    seedById.set(seed.id, seed);
  });

  const videoById = new Map<string, GraphNode>();
  const videosByChannel = new Map<string, GraphNode[]>();
  const seedVideoCounts = new Map<string, number>();
  const connected = new Set<string>();
  for (const edge of data.edges) {
    connected.add(edge.from);
    connected.add(edge.to);
  }
  const isolatedVideos = new Set<string>();
  for (const node of data.nodes) {
    videoById.set(node.id, node);
    if (!connected.has(node.id)) isolatedVideos.add(node.id);
    let list = videosByChannel.get(node.channel_key);
    if (!list) {
      list = [];
      videosByChannel.set(node.channel_key, list);
    }
    list.push(node);
    if (node.seed_id) {
      seedVideoCounts.set(
        node.seed_id,
        (seedVideoCounts.get(node.seed_id) ?? 0) + 1,
      );
    }
  }
  const channelLabels = channelLabelsFrom(data);

  const seedLinksByKey = new Map<
    string,
    GraphSeedLink & { key: string; edgeKey: string }
  >();
  const linkRecords = data.seed_links.map((link) => {
    const key = pairKey(link.a, link.b);
    const edgeKey = `seedlink:${key}`;
    const record = { ...link, key, edgeKey };
    seedLinksByKey.set(key, record);
    return record;
  });
  const pairVideos = pairVideosFrom(data, linkRecords);

  const graph = new Graph({ multi: true, type: "undirected" });
  const nodeRecords: Array<{ id: string; attrs: Record<string, unknown> }> = [];
  const edgeRecords: Array<{
    key: string;
    source: string;
    target: string;
    attrs: Record<string, unknown>;
    weight: number;
    layout: boolean;
  }> = [];

  for (const seed of data.seeds) {
    const color = seedColors.get(seed.id) ?? SEED_COLORS[0];
    nodeRecords.push({
      id: seedNodeId(seed.id),
      attrs: {
        kind: "seed",
        seedId: seed.id,
        seedKind: seed.kind,
        seedValue: seed.value,
        seedIndex: seedIndex.get(seed.id),
        label: truncate(seed.label, 26),
        fullLabel: seed.label,
        color,
        size: 17,
        x: 0,
        y: 0,
        seedRoots: seed.roots.length,
        channelOnly: seed.channel_only,
        isolated: false,
        reachSeedIds: [seed.id],
      },
    });
  }

  if (mode === "videos" || mode === "hubs") {
    for (const node of data.nodes) {
      const color = node.seed_id
        ? (seedColors.get(node.seed_id) ?? UNTRACKED_COLOR)
        : UNTRACKED_COLOR;
      const size =
        node.state === "expanded"
          ? 6.2
          : node.state === "rejected"
            ? 3.8
            : node.state === "untracked"
              ? 4.6
              : 4.4;
      nodeRecords.push({
        id: node.id,
        attrs: {
          kind: "video",
          videoId: node.id,
          title: node.title,
          label: truncate(node.title, 70),
          fullLabel: node.title,
          channelKey: node.channel_key,
          channelLabel: channelLabels.get(node.channel_key) ?? node.channel_title,
          state: node.state,
          seedId: node.seed_id,
          reachSeedIds: node.reach_seed_ids,
          publishedAt: node.published_at,
          durationS: node.duration_s,
          lang: node.lang,
          isShort: node.is_short,
          depth: node.depth,
          isolated: isolatedVideos.has(node.id),
          color,
          size,
          x: 0,
          y: 0,
        },
      });
    }
    if (mode === "hubs") {
      for (const [channelKey, videos] of videosByChannel) {
        nodeRecords.push({
          id: channelNodeId(channelKey),
          attrs: {
            kind: "channelHub",
            channelKey,
            channelLabel: channelLabels.get(channelKey) ?? "unknown channel",
            label: truncate(channelLabels.get(channelKey) ?? "channel", 22),
            fullLabel: channelLabels.get(channelKey) ?? "unknown channel",
            color: "#94a3b8",
            size: 9 + Math.min(9, Math.sqrt(videos.length) * 1.1),
            totalVideos: videos.length,
            isolated: false,
            x: 0,
            y: 0,
          },
        });
      }
    }
  } else {
    for (const [channelKey, videos] of videosByChannel) {
      const seedCounts = new Map<string, number>();
      const pairKeys = new Set<string>();
      let hasVisibleOwner = false;
      for (const video of videos) {
        if (video.seed_id) {
          seedCounts.set(video.seed_id, (seedCounts.get(video.seed_id) ?? 0) + 1);
          hasVisibleOwner = true;
        }
        if (video.reach_seed_ids.length >= 2) {
          for (let i = 0; i < video.reach_seed_ids.length; i += 1) {
            for (let j = i + 1; j < video.reach_seed_ids.length; j += 1) {
              const key = pairKey(video.reach_seed_ids[i], video.reach_seed_ids[j]);
              if (seedLinksByKey.has(key)) pairKeys.add(key);
            }
          }
        }
      }
      let dominantSeed: string | null = null;
      let best = -1;
      for (const [seedId, count] of seedCounts) {
        const order = seedIndex.get(seedId) ?? Number.MAX_SAFE_INTEGER;
        const bestOrder = dominantSeed
          ? (seedIndex.get(dominantSeed) ?? Number.MAX_SAFE_INTEGER)
          : Number.MAX_SAFE_INTEGER;
        if (count > best || (count === best && order < bestOrder)) {
          dominantSeed = seedId;
          best = count;
        }
      }
      const color = dominantSeed
        ? (seedColors.get(dominantSeed) ?? UNTRACKED_COLOR)
        : UNTRACKED_COLOR;
      const ownerSeeds = [...seedCounts.keys()].sort(
        (a, b) => (seedIndex.get(a) ?? 0) - (seedIndex.get(b) ?? 0),
      );
      const channelLabel = channelLabels.get(channelKey) ?? "unknown channel";
      nodeRecords.push({
        id: channelNodeId(channelKey),
        attrs: {
          kind: "channel",
          channelKey,
          channelLabel,
          label: truncate(channelLabel, 26),
          fullLabel: channelLabel,
          videoIds: videos.map((video) => video.id),
          videoCount: videos.length,
          ownerSeeds,
          mixedSeeds: ownerSeeds.length > 1,
          reachPairKeys: [...pairKeys],
          color,
          size: 7 + Math.min(15, Math.sqrt(videos.length) * 1.6),
          x: 0,
          y: 0,
          isolated: videos.every((video) => isolatedVideos.has(video.id)),
          stateCounts: videos.reduce<Record<string, number>>((acc, video) => {
            acc[video.state] = (acc[video.state] ?? 0) + 1;
            return acc;
          }, {}),
          hasOwner: hasVisibleOwner,
        },
      });
    }
  }

  const addEdge = (
    key: string,
    source: string,
    target: string,
    kind: string,
    attrs: Record<string, unknown>,
    weight: number,
    layout: boolean,
  ) => {
    if (source === target) return;
    edgeRecords.push({
      key,
      source,
      target,
      attrs: { kind, ...attrs },
      weight,
      layout,
    });
  };

  if (mode === "videos" || mode === "hubs") {
    for (const edge of data.edges) {
      if (!videoById.has(edge.from) || !videoById.has(edge.to)) continue;
      addEdge(
        `rel:${edge.from}>${edge.to}:${edge.source}`,
        edge.from,
        edge.to,
        "related",
        { color: "#3b4a5f", size: 0.55 },
        1,
        true,
      );
    }
    for (const seed of data.seeds) {
      const color = seedColors.get(seed.id) ?? SEED_COLORS[0];
      for (const root of seed.roots) {
        if (!videoById.has(root)) continue;
        addEdge(
          `root:${seed.id}>${root}`,
          seedNodeId(seed.id),
          root,
          "root",
          { color, size: 0.7, seedId: seed.id },
          0.35,
          true,
        );
      }
    }
    if (mode === "hubs") {
      for (const [channelKey, videos] of videosByChannel) {
        for (const video of videos) {
          addEdge(
            `member:${channelKey}>${video.id}`,
            channelNodeId(channelKey),
            video.id,
            "membership",
            { color: "#4b5563", size: 0.3 },
            0.12,
            true,
          );
        }
      }
    }
  } else {
    const aggregate = new Map<string, { a: string; b: string; count: number }>();
    for (const edge of data.edges) {
      const from = videoById.get(edge.from);
      const to = videoById.get(edge.to);
      if (!from || !to) continue;
      const a = from.channel_key < to.channel_key ? from.channel_key : to.channel_key;
      const b = from.channel_key < to.channel_key ? to.channel_key : from.channel_key;
      if (a === b) continue;
      const key = `${a}|${b}`;
      const item = aggregate.get(key);
      if (item) item.count += 1;
      else aggregate.set(key, { a, b, count: 1 });
    }
    for (const [key, item] of aggregate) {
      addEdge(
        `ch:${key}`,
        channelNodeId(item.a),
        channelNodeId(item.b),
        "channel",
        {
          color: "#3b4a5f",
          size: 0.45 + Math.min(1.4, Math.log1p(item.count) * 0.22),
          channelA: item.a,
          channelB: item.b,
          count: item.count,
        },
        Math.min(4, 0.5 + Math.log1p(item.count)),
        true,
      );
    }
    for (const seed of data.seeds) {
      const color = seedColors.get(seed.id) ?? SEED_COLORS[0];
      const byChannel = new Map<string, string[]>();
      for (const root of seed.roots) {
        const video = videoById.get(root);
        if (!video) continue;
        let ids = byChannel.get(video.channel_key);
        if (!ids) {
          ids = [];
          byChannel.set(video.channel_key, ids);
        }
        ids.push(root);
      }
      for (const [channelKey, videoIds] of byChannel) {
        addEdge(
          `root:${seed.id}>${channelKey}`,
          seedNodeId(seed.id),
          channelNodeId(channelKey),
          "root",
          { color, size: 0.7, seedId: seed.id, videoIds },
          0.35,
          true,
        );
      }
    }
  }

  for (const link of linkRecords) {
    addEdge(
      link.edgeKey,
      seedNodeId(link.a),
      seedNodeId(link.b),
      "seedlink",
      {
        color: "#e2e8f0",
        size: 1.1,
        pairKey: link.key,
        a: link.a,
        b: link.b,
        shared: link.shared,
      },
      1,
      false,
    );
  }

  // --- deterministic tile layout for the initial graph ---------------------
  const nodeIds = nodeRecords.map((node) => node.id);
  const adjacency = new Map<string, string[]>();
  for (const id of nodeIds) adjacency.set(id, []);
  const layoutEdges: LayoutEdge[] = [];
  for (const edge of edgeRecords) {
    if (!edge.layout) continue;
    layoutEdges.push({
      source: edge.source,
      target: edge.target,
      weight: edge.weight,
    });
    const a = adjacency.get(edge.source);
    const b = adjacency.get(edge.target);
    if (a) a.push(edge.target);
    if (b) b.push(edge.source);
  }

  const components: string[][] = [];
  const managed = new Set<string>();
  for (const id of nodeIds) {
    if (managed.has(id)) continue;
    const queue = [id];
    managed.add(id);
    const component: string[] = [];
    while (queue.length) {
      const current = queue.pop() as string;
      component.push(current);
      for (const next of adjacency.get(current) ?? []) {
        if (!managed.has(next)) {
          managed.add(next);
          queue.push(next);
        }
      }
    }
    components.push(component);
  }
  const nonIsolates = components
    .filter((component) => component.length > 1)
    .sort((a, b) => {
      if (b.length !== a.length) return b.length - a.length;
      return (a[0] ?? "") < (b[0] ?? "") ? -1 : 1;
    });
  const isolateNodes = components
    .filter((component) => component.length === 1)
    .map((component) => component[0]);

  const sideFor = (count: number) => Math.max(105, Math.sqrt(count) * 34);
  const isolateSide = Math.max(180, Math.sqrt(Math.max(1, isolateNodes.length)) * 24);
  const gap = 120;
  const rowLimit = Math.max((nonIsolates[0] ? sideFor(nonIsolates[0].length) : 800) * 1.45, 1200);
  let cursorX = 0;
  let cursorY = 0;
  let rowHeight = 0;
  const placeTile = (width: number, height: number): Rect => {
    if (cursorX > 0 && cursorX + width > rowLimit) {
      cursorX = 0;
      cursorY += rowHeight + gap;
      rowHeight = 0;
    }
    const tile = { x: cursorX, y: cursorY, width, height };
    cursorX += width + gap;
    rowHeight = Math.max(rowHeight, height);
    return tile;
  };

  const componentTiles = new Map<string, Rect>();
  for (const component of nonIsolates) {
    const side = sideFor(component.length);
    const tile = placeTile(side, side);
    for (const id of component) componentTiles.set(id, tile);
  }
  const isolateTile = placeTile(isolateSide, isolateSide);

  const initialPositions = new Map<string, { x: number; y: number }>();
  const goldenAngle = Math.PI * (3 - Math.sqrt(5));
  let compOrdinal = 0;
  for (const component of nonIsolates) {
    const tile = componentTiles.get(component[0]) as Rect;
    const centerX = tile.x + tile.width / 2;
    const centerY = tile.y + tile.height / 2;
    const maxRadius = tile.width * 0.4;
    const ordered = [...component].sort();
    ordered.forEach((id, index) => {
      const radius = maxRadius * Math.sqrt((index + 0.5) / Math.max(1, ordered.length));
      const angle = index * goldenAngle + compOrdinal * 0.73;
      initialPositions.set(id, {
        x: centerX + Math.cos(angle) * radius,
        y: centerY + Math.sin(angle) * radius,
      });
    });
    compOrdinal += 1;
  }
  if (isolateNodes.length) {
    const cols = Math.ceil(Math.sqrt(isolateNodes.length));
    const cell = isolateTile.width / cols;
    const rows = Math.ceil(isolateNodes.length / cols);
    isolateNodes.forEach((id, index) => {
      const col = index % cols;
      const row = Math.floor(index / cols);
      initialPositions.set(id, {
        x: isolateTile.x + (col + 0.5) * cell,
        y: isolateTile.y + Math.min(rows, (row + 0.5) * cell),
      });
    });
  }
  for (const node of nodeRecords) {
    const pos = initialPositions.get(node.id) ?? { x: 0, y: 0 };
    node.attrs.x = pos.x;
    node.attrs.y = pos.y;
    graph.addNode(node.id, node.attrs);
  }
  for (const edge of edgeRecords) {
    graph.addEdgeWithKey(edge.key, edge.source, edge.target, edge.attrs);
  }

  const componentIndex = new Map<string, number>();
  nonIsolates.forEach((component, index) => {
    for (const id of component) componentIndex.set(id, index);
  });
  const componentEdges = new Map<number, LayoutEdge[]>();
  for (const edge of layoutEdges) {
    const index = componentIndex.get(edge.source);
    if (index === undefined || componentIndex.get(edge.target) !== index) continue;
    let list = componentEdges.get(index);
    if (!list) {
      list = [];
      componentEdges.set(index, list);
    }
    list.push(edge);
  }
  const layoutComponents: LayoutComponent[] = [];
  nonIsolates.forEach((component, index) => {
    const edges = componentEdges.get(index) ?? [];
    if (component.length < 3 || edges.length === 0) return;
    const tile = componentTiles.get(component[0]) as Rect;
    layoutComponents.push({
      id: index,
      nodeIds: [...component],
      edges,
      tile,
      iterations:
        component.length > 2500 ? 55 : component.length > 500 ? 70 : 90,
    });
  });

  return {
    graph,
    data,
    mode,
    seedIndex,
    seedColors,
    seedById,
    videoById,
    videosByChannel,
    channelLabels,
    isolatedVideos,
    seedVideoCounts,
    seedLinksByKey,
    pairVideos,
    layoutComponents,
  };
}

export function buildLayoutRequest(
  model: GraphModel,
  extraIterations = 0,
): LayoutRequest {
  const components: LayoutRequestComponent[] = [];
  for (const component of model.layoutComponents) {
    const nodes: Array<{ id: string; x: number; y: number }> = [];
    for (const id of component.nodeIds) {
      if (!model.graph.hasNode(id)) continue;
      nodes.push({
        id,
        x: model.graph.getNodeAttribute(id, "x") as number,
        y: model.graph.getNodeAttribute(id, "y") as number,
      });
    }
    if (nodes.length < 3) continue;
    components.push({
      id: component.id,
      nodes,
      edges: component.edges,
      iterations: component.iterations + extraIterations,
    });
  }
  return { components };
}

export function applyLayoutResult(
  model: GraphModel,
  result: LayoutResult,
): void {
  for (const component of model.layoutComponents) {
    const positions: Array<{ id: string; x: number; y: number }> = [];
    for (const id of component.nodeIds) {
      const position = result.positions[id];
      if (position) positions.push({ id, ...position });
    }
    if (positions.length < 2) continue;
    let minX = Infinity;
    let maxX = -Infinity;
    let minY = Infinity;
    let maxY = -Infinity;
    for (const pos of positions) {
      if (pos.x < minX) minX = pos.x;
      if (pos.x > maxX) maxX = pos.x;
      if (pos.y < minY) minY = pos.y;
      if (pos.y > maxY) maxY = pos.y;
    }
    const pad = 0.08;
    const innerWidth = component.tile.width * (1 - pad * 2);
    const innerHeight = component.tile.height * (1 - pad * 2);
    const spanX = Math.max(1e-6, maxX - minX);
    const spanY = Math.max(1e-6, maxY - minY);
    const scale = Math.min(innerWidth / spanX, innerHeight / spanY);
    const drawnWidth = spanX * scale;
    const drawnHeight = spanY * scale;
    const offsetX =
      component.tile.x +
      component.tile.width / 2 -
      (minX + spanX / 2) * scale -
      (0);
    const offsetY =
      component.tile.y +
      component.tile.height / 2 -
      (minY + spanY / 2) * scale -
      (0);
    // Center the fitted bounding box inside the tile (no extra shift needed
    // because both extents are anchored to the tile centre).
    void drawnWidth;
    void drawnHeight;
    for (const pos of positions) {
      model.graph.setNodeAttribute(pos.id, "x", pos.x * scale + offsetX);
      model.graph.setNodeAttribute(pos.id, "y", pos.y * scale + offsetY);
    }
  }
}

function isVideoVisible(
  node: GraphNode,
  options: VisibilityOptions,
  model: GraphModel,
): boolean {
  if (node.seed_id && options.hiddenSeeds.has(node.seed_id)) return false;
  if (options.hiddenStates.has(node.state)) return false;
  if (options.hideIsolated && model.isolatedVideos.has(node.id)) return false;
  return true;
}

export function computeVisibility(
  model: GraphModel,
  options: VisibilityOptions,
): VisibilityResult {
  const visibleVideoIds = new Set<string>();
  for (const node of model.data.nodes) {
    if (isVideoVisible(node, options, model)) visibleVideoIds.add(node.id);
  }
  const visibleSeedIds = new Set<string>();
  for (const seed of model.data.seeds) {
    if (!options.hiddenSeeds.has(seed.id)) visibleSeedIds.add(seed.id);
  }

  const hiddenNodes = new Set<string>();
  const hiddenEdges = new Set<string>();
  const visibleChannelKeys = new Set<string>();

  const visibleSharedByPair = new Map<string, Set<string>>();
  for (const [key, shared] of model.pairVideos) {
    const visibleShared = new Set<string>();
    for (const id of shared) {
      if (visibleVideoIds.has(id)) visibleShared.add(id);
    }
    visibleSharedByPair.set(key, visibleShared);
  }

  if (model.mode === "channels") {
    for (const [channelKey, videos] of model.videosByChannel) {
      let anyVisible = false;
      let anyNonIsolated = false;
      for (const video of videos) {
        if (!visibleVideoIds.has(video.id)) continue;
        anyVisible = true;
        if (!model.isolatedVideos.has(video.id)) anyNonIsolated = true;
      }
      if (anyVisible && (!options.hideIsolated || anyNonIsolated)) {
        visibleChannelKeys.add(channelKey);
      }
    }
    const visibleChannelNodes = new Set<string>();
    for (const key of visibleChannelKeys) {
      visibleChannelNodes.add(channelNodeId(key));
    }
    model.graph.forEachNode((nodeId, attrs) => {
      const kind = attrs.kind as string;
      let visible = false;
      if (kind === "seed") {
        visible = visibleSeedIds.has(attrs.seedId as string);
      } else if (kind === "channel") {
        visible = visibleChannelNodes.has(nodeId);
      }
      if (!visible) hiddenNodes.add(nodeId);
    });
    model.graph.forEachEdge((edgeKey, attrs, source, target) => {
      const kind = attrs.kind as string;
      let visible = false;
      if (kind === "seedlink") {
        const key = attrs.pairKey as string;
        visible =
          options.showSeedLinks &&
          visibleSeedIds.has(attrs.a as string) &&
          visibleSeedIds.has(attrs.b as string) &&
          (visibleSharedByPair.get(key)?.size ?? 0) > 0;
      } else if (kind === "channel") {
        visible = !hiddenNodes.has(source) && !hiddenNodes.has(target);
      } else if (kind === "root") {
        const videoIds = attrs.videoIds as string[];
        visible =
          visibleSeedIds.has(attrs.seedId as string) &&
          videoIds.some((id) => visibleVideoIds.has(id)) &&
          !hiddenNodes.has(source) &&
          !hiddenNodes.has(target);
      }
      if (!visible) hiddenEdges.add(edgeKey);
    });
  } else {
    const visibleHubChannels = new Set<string>();
    for (const [channelKey, videos] of model.videosByChannel) {
      if (videos.some((video) => visibleVideoIds.has(video.id))) {
        visibleHubChannels.add(channelKey);
      }
    }
    visibleChannelKeys.clear();
    for (const key of visibleHubChannels) visibleChannelKeys.add(key);

    model.graph.forEachNode((nodeId, attrs) => {
      const kind = attrs.kind as string;
      let visible = false;
      if (kind === "video") {
        visible = visibleVideoIds.has(nodeId);
      } else if (kind === "seed") {
        visible = visibleSeedIds.has(attrs.seedId as string);
      } else if (kind === "channelHub") {
        visible = visibleHubChannels.has(attrs.channelKey as string);
      }
      if (!visible) hiddenNodes.add(nodeId);
    });
    model.graph.forEachEdge((edgeKey, attrs, source, target) => {
      const kind = attrs.kind as string;
      let visible = false;
      if (kind === "seedlink") {
        const key = attrs.pairKey as string;
        visible =
          options.showSeedLinks &&
          visibleSeedIds.has(attrs.a as string) &&
          visibleSeedIds.has(attrs.b as string) &&
          (visibleSharedByPair.get(key)?.size ?? 0) > 0;
      } else {
        visible = !hiddenNodes.has(source) && !hiddenNodes.has(target);
      }
      if (!visible) hiddenEdges.add(edgeKey);
    });
  }

  const pairStats: VisiblePairStat[] = [];
  for (const link of model.seedLinksByKey.values()) {
    pairStats.push({
      key: link.key,
      a: link.a,
      b: link.b,
      shared: link.shared,
      visibleShared: visibleSharedByPair.get(link.key)?.size ?? 0,
      edgeKey: link.edgeKey,
    });
  }

  let activePair: PairRef | null = null;
  const highlightNodes = new Set<string>();
  if (options.activePairKey && model.seedLinksByKey.has(options.activePairKey)) {
    const link = model.seedLinksByKey.get(options.activePairKey);
    if (link) {
      activePair = { key: link.key, a: link.a, b: link.b };
      const shared = visibleSharedByPair.get(link.key) ?? new Set<string>();
      if (model.mode === "channels") {
        for (const videoId of shared) {
          const video = model.videoById.get(videoId);
          if (!video) continue;
          if (visibleChannelKeys.has(video.channel_key)) {
            highlightNodes.add(channelNodeId(video.channel_key));
          }
        }
      } else {
        for (const videoId of shared) highlightNodes.add(videoId);
      }
    }
  }

  return {
    hiddenNodes,
    hiddenEdges,
    visibleVideoIds,
    visibleSeedIds,
    visibleChannelKeys,
    visibleVideoCount: visibleVideoIds.size,
    visibleNodeCount: model.graph.order - hiddenNodes.size,
    visibleEdgeCount: model.graph.size - hiddenEdges.size,
    pairStats,
    activePair,
    highlightNodes,
  };
}

export function seedDisplayName(
  seed: GraphSeed,
  duplicates: Set<string>,
): string {
  const base = truncate(seed.label, 22);
  if (duplicates.has(seed.label)) {
    return `${base} ·${seed.value.includes("youtube.com/channel/") ? "url" : seed.value.slice(0, 4)}`;
  }
  return base;
}

export function duplicateSeedLabels(seeds: GraphSeed[]): Set<string> {
  const counts = new Map<string, number>();
  for (const seed of seeds) {
    counts.set(seed.label, (counts.get(seed.label) ?? 0) + 1);
  }
  const out = new Set<string>();
  for (const [label, count] of counts) {
    if (count > 1) out.add(label);
  }
  return out;
}
