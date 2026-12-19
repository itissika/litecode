import type { CSSProperties } from "react";

import type { KnowledgeMentionCandidate } from "../../lib/knowledge/flowProjection";
import { MentionEditor } from "../mention/MentionEditor";

export function KnowledgeBodyEditor({
  label,
  sourceId,
  value,
  candidates,
  rows,
  autoFocus = false,
  onChange,
  onBlur,
}: {
  label: string;
  sourceId: string;
  value: string;
  candidates: readonly KnowledgeMentionCandidate[];
  rows: number;
  autoFocus?: boolean;
  onChange: (next: string) => void;
  onBlur?: () => void;
}) {
  const style: CSSProperties = { minHeight: `${Math.max(rows, 3) * 1.15}rem` };
  return (
    <MentionEditor
      label={label}
      sourceId={sourceId}
      value={value}
      candidates={candidates}
      className="knowledge-source-input knowledge-source-body"
      style={style}
      autoFocus={autoFocus}
      onChange={onChange}
      onBlur={onBlur}
    />
  );
}
