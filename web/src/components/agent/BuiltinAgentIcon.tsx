import type { ReactNode } from "react";

interface AgentVisual {
  bg: string;
  fg: string;
  svg: ReactNode;
}

const AGENT_VISUALS: Record<string, AgentVisual> = {
  default: {
    bg: "bg-blue-500/12 border-blue-500/25",
    fg: "text-blue-400",
    svg: (
      <svg viewBox="0 0 28 28" fill="none" className="h-5 w-5" aria-hidden>
        <rect x="3.5" y="5" width="21" height="18" rx="4" stroke="currentColor" strokeWidth="1.75" />
        <path d="M8.5 11.5L12 14.5L8.5 17.5" stroke="currentColor" strokeWidth="1.75" strokeLinecap="round" strokeLinejoin="round" />
        <path d="M14.5 17.5H19.5" stroke="currentColor" strokeWidth="1.75" strokeLinecap="round" />
        <circle cx="19" cy="10" r="1.5" fill="currentColor" />
      </svg>
    ),
  },
  plan: {
    bg: "bg-emerald-500/12 border-emerald-500/25",
    fg: "text-emerald-400",
    svg: (
      <svg viewBox="0 0 28 28" fill="none" className="h-5 w-5" aria-hidden>
        <rect x="4" y="4" width="8.5" height="8.5" rx="2" stroke="currentColor" strokeWidth="1.75" />
        <rect x="15.5" y="15.5" width="8.5" height="8.5" rx="2" stroke="currentColor" strokeWidth="1.75" />
        <circle cx="19.75" cy="8.25" r="3.5" stroke="currentColor" strokeWidth="1.75" />
        <path d="M8.25 12.5V19.75H15.5" stroke="currentColor" strokeWidth="1.75" strokeLinecap="round" strokeLinejoin="round" />
      </svg>
    ),
  },
  orchestrator: {
    bg: "bg-amber-500/12 border-amber-500/25",
    fg: "text-amber-400",
    svg: (
      <svg viewBox="0 0 28 28" fill="none" className="h-5 w-5" aria-hidden>
        <circle cx="14" cy="14" r="3.5" fill="currentColor" fillOpacity="0.22" stroke="currentColor" strokeWidth="1.75" />
        <circle cx="14" cy="5.5" r="2.25" stroke="currentColor" strokeWidth="1.65" />
        <circle cx="6.5" cy="20.5" r="2.25" stroke="currentColor" strokeWidth="1.65" />
        <circle cx="21.5" cy="20.5" r="2.25" stroke="currentColor" strokeWidth="1.65" />
        <path d="M14 7.75V10.5M11.2 16.1L8.3 18.8M16.8 16.1L19.7 18.8" stroke="currentColor" strokeWidth="1.65" strokeLinecap="round" />
      </svg>
    ),
  },
  explore: {
    bg: "bg-cyan-500/12 border-cyan-500/25",
    fg: "text-cyan-400",
    svg: (
      <svg viewBox="0 0 28 28" fill="none" className="h-5 w-5" aria-hidden>
        <circle cx="12.5" cy="12.5" r="6.75" stroke="currentColor" strokeWidth="1.75" />
        <path d="M17.5 17.5L23 23" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" />
        <path d="M12.5 9L14.2 12.5L12.5 16L10.8 12.5L12.5 9Z" fill="currentColor" />
      </svg>
    ),
  },
  general: {
    bg: "bg-violet-500/12 border-violet-500/25",
    fg: "text-violet-400",
    svg: (
      <svg viewBox="0 0 28 28" fill="none" className="h-5 w-5" aria-hidden>
        <path d="M14 4L22.5 9V19L14 24L5.5 19V9L14 4Z" stroke="currentColor" strokeWidth="1.75" strokeLinejoin="round" />
        <path d="M14 14L22.5 9M14 14L5.5 9M14 14V24" stroke="currentColor" strokeWidth="1.6" strokeLinejoin="round" />
        <circle cx="14" cy="14" r="1.75" fill="currentColor" />
      </svg>
    ),
  },
  verification: {
    bg: "bg-teal-500/12 border-teal-500/25",
    fg: "text-teal-400",
    svg: (
      <svg viewBox="0 0 28 28" fill="none" className="h-5 w-5" aria-hidden>
        <path
          d="M14 4L22 7.2V13.8C22 18.8 18.6 22.7 14 24.2C9.4 22.7 6 18.8 6 13.8V7.2L14 4Z"
          stroke="currentColor"
          strokeWidth="1.75"
          strokeLinejoin="round"
        />
        <path
          d="M10.5 14.2L13 16.7L17.8 11.7"
          stroke="currentColor"
          strokeWidth="1.85"
          strokeLinecap="round"
          strokeLinejoin="round"
        />
      </svg>
    ),
  },
};

const FALLBACK_VISUAL: AgentVisual = AGENT_VISUALS.default;

export function BuiltinAgentIcon({
  id,
  className = "",
}: {
  id: string;
  className?: string;
}) {
  const visual = AGENT_VISUALS[id] ?? FALLBACK_VISUAL;
  return (
    <div
      className={`flex h-11 w-11 shrink-0 items-center justify-center rounded-xl border ${visual.bg} ${visual.fg} ${className}`}
      aria-hidden
    >
      {visual.svg}
    </div>
  );
}
