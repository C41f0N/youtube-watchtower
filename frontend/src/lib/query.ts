import { useEffect, useState } from "react";

export type Query = {
  q: string;
  lang: string;
  days: number;
  minDuration: number;
  hideShorts: boolean;
  /** Selected video for the detail view; empty when closed. */
  v: string;
  /** Main view: hybrid search or the traversed recommendation graph. */
  view: "search" | "graph";
};

export const EMPTY_QUERY: Query = {
  q: "",
  lang: "",
  days: 0,
  minDuration: 0,
  hideShorts: false,
  v: "",
  view: "search",
};

export function parseQuery(params: URLSearchParams): Query {
  return {
    q: params.get("q") ?? "",
    lang: params.get("lang") ?? "",
    days: Number(params.get("days") ?? 0) || 0,
    minDuration: Number(params.get("dur") ?? 0) || 0,
    hideShorts: params.get("shorts") === "0",
    v: params.get("v") ?? "",
    view: params.get("view") === "graph" ? "graph" : "search",
  };
}

export function serializeQuery(query: Query): string {
  const params = new URLSearchParams();
  if (query.q) params.set("q", query.q);
  if (query.lang) params.set("lang", query.lang);
  if (query.days) params.set("days", String(query.days));
  if (query.minDuration) params.set("dur", String(query.minDuration));
  if (query.hideShorts) params.set("shorts", "0");
  if (query.v) params.set("v", query.v);
  if (query.view === "graph") params.set("view", "graph");
  return params.toString();
}

/**
 * The query lives in the URL so a refresh, a bookmark, or the back button all
 * restore the same results without needing a router.
 */
export function useUrlQuery(): [Query, (next: Query) => void] {
  const [query, setQuery] = useState<Query>(() =>
    parseQuery(new URLSearchParams(window.location.search)),
  );

  useEffect(() => {
    const onPop = () => {
      setQuery(parseQuery(new URLSearchParams(window.location.search)));
    };
    window.addEventListener("popstate", onPop);
    return () => window.removeEventListener("popstate", onPop);
  }, []);

  const update = (next: Query) => {
    const search = serializeQuery(next);
    const url = search ? `?${search}` : window.location.pathname;
    window.history.pushState(null, "", url);
    setQuery(next);
  };

  return [query, update];
}
