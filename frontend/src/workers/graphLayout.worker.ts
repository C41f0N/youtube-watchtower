import Graph from "graphology";
import forceAtlas2 from "graphology-layout-forceatlas2";
import type { LayoutRequest, LayoutResult } from "../lib/graph";

// Casting keeps DOM typings from leaking into this module worker file.
const scope = self as unknown as {
  onmessage: ((event: MessageEvent<LayoutRequest>) => void) | null;
  postMessage: (message: LayoutResult) => void;
};

scope.onmessage = (event) => {
  const positions: LayoutResult["positions"] = {};
  for (const component of event.data.components) {
    if (component.nodes.length < 3 || component.edges.length === 0) {
      for (const node of component.nodes) {
        positions[node.id] = { x: node.x, y: node.y };
      }
      continue;
    }
    const graph = new Graph({ multi: true, type: "undirected" });
    for (const node of component.nodes) {
      graph.addNode(node.id, { x: node.x, y: node.y, size: 4 });
    }
    for (const edge of component.edges) {
      if (edge.source === edge.target) continue;
      if (!graph.hasNode(edge.source) || !graph.hasNode(edge.target)) continue;
      graph.addEdge(edge.source, edge.target, {
        weight: Math.max(0.05, edge.weight),
      });
    }
    forceAtlas2.assign(graph, {
      iterations: Math.max(10, Math.min(150, component.iterations)),
      settings: {
        barnesHutOptimize: true,
        barnesHutTheta: 0.7,
        scalingRatio: 10,
        strongGravityMode: false,
        gravity: 0.8,
        slowDown: 2,
        adjustSizes: false,
        linLogMode: false,
        outboundAttractionDistribution: false,
        edgeWeightInfluence: 0.5,
      },
    });
    graph.forEachNode((id, attrs) => {
      positions[id] = {
        x: attrs.x as number,
        y: attrs.y as number,
      };
    });
  }
  scope.postMessage({ positions });
};
