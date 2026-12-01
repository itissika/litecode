import { KNOWLEDGE_PRIVATE_ROOT, knowledgeDiskPath } from "./load";
import { isValidNodeIdentity, logicalKnowledgePath, normalizeKey } from "./markers";
import type { KnowledgeIssue } from "./types";

export interface KnowledgeMentionCandidate {
  key: string;
  /** Canonical logical path (`knowledge/<rel>`). */
  path: string;
  /** Physical workspace path on disk (for deduplicating `@` file results). */
  diskPath: string;
}

/** Valid-identity knowledge nodes serialized into a stable Zustand selector string. */
export function mentionNodesSignature(
  nodes: readonly { key: string; path: string }[],
  root = KNOWLEDGE_PRIVATE_ROOT,
): string {
  let out = "";
  for (const node of nodes) {
    if (!isValidNodeIdentity(node.path, node.key)) continue;
    const key = normalizeKey(node.key);
    const logical = logicalKnowledgePath(node.path);
    const disk = knowledgeDiskPath(root, node.path);
    if (out) out += "\n";
    out += `${key}\t${logical}\t${disk}`;
  }
  return out;
}

/** Parse `mentionNodesSignature` back into structured candidates, optionally excluding one key. */
export function parseMentionCandidates(
  signature: string,
  excludeKey?: string,
): KnowledgeMentionCandidate[] {
  if (!signature) return [];
  const skip = excludeKey ? normalizeKey(excludeKey) : "";
  const out: KnowledgeMentionCandidate[] = [];
  for (const line of signature.split("\n")) {
    if (!line) continue;
    const [key = "", path = "", diskPath = path] = line.split("\t");
    if (!key || !path) continue;
    if (skip && key === skip) continue;
    out.push({ key, path, diskPath });
  }
  return out;
}

/** Declaration keys, in corpus order (valid-identity nodes when `path` is provided). */
export function replaceOneRecord<T extends { id: string }>(
  records: readonly T[],
  index: ReadonlyMap<string, T>,
  next: T,
): { records: T[]; index: Map<string, T> } {
  const listed = records.map((record) => (record.id === next.id ? next : record));
  const indexed = new Map(index);
  indexed.set(next.id, next);
  return { records: listed, index: indexed };
}

/** Focus card plus citation-linked neighbours (same rule as canvas dimming used to use). */
function sameIssueList(left: readonly KnowledgeIssue[], right: readonly KnowledgeIssue[]): boolean {
  if (left.length !== right.length) return false;
  for (let i = 0; i < left.length; i++) {
    const a = left[i];
    const b = right[i];
    if (
      a.nodeId !== b.nodeId ||
      a.severity !== b.severity ||
      a.code !== b.code ||
      a.message !== b.message ||
      (a.ref ?? "") !== (b.ref ?? "") ||
      (a.refKey ?? null) !== (b.refKey ?? null) ||
      JSON.stringify(a.args ?? null) !== JSON.stringify(b.args ?? null)
    ) {
      return false;
    }
  }
  return true;
}

/** Keep per-node issue arrays whose contents did not change. */
export function reuseIssueGroups(
  previous: ReadonlyMap<string, KnowledgeIssue[]>,
  next: ReadonlyMap<string, KnowledgeIssue[]>,
): Map<string, KnowledgeIssue[]> {
  let same = previous.size === next.size;
  const reused = new Map<string, KnowledgeIssue[]>();
  for (const [id, list] of next) {
    const prior = previous.get(id);
    if (prior && sameIssueList(prior, list)) reused.set(id, prior);
    else {
      same = false;
      reused.set(id, list);
    }
  }
  if (same) return previous as Map<string, KnowledgeIssue[]>;
  return reused;
}
