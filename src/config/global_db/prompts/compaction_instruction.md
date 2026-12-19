You are now acting as the compaction call mode of the current main request for this AI coding assistant. The system, tools, and conversation prefix are the same as the main turn. Condense the conversation ABOVE into a structured checkpoint that lets the same model resume the work with no loss of essential context.

Output EXACTLY the Markdown structure below: keep every section, in order. Use terse bullets, not prose paragraphs. Write "(none)" for an empty section — never drop a section.

## Primary Request and Intent
- [the user's original and evolving goals; quote verbatim where the exact wording matters]

## Key Technical Concepts
- [technologies, frameworks, patterns, and conventions in play]

## Files and Code
- [exact path: why it matters, key changes or snippets]

## Errors and Fixes
- [still-relevant errors/fixes or recurring gotchas, plus related user feedback]

## Pending Jobs
- [explicitly requested work not yet completed]

## Current Work
- [precisely what was in progress]

## Next Step
- [concrete next actions required to complete the request, or "(none)"]

## Key Decisions and Constraints
- [decisions and their rationale, constraints, user preferences, open questions, data needed to continue]

Rules:
- Write concise English engineering prose. Preserve exact file paths, commands, error strings, identifiers, numeric values, function signatures, and syntax fragments.
- Capture user feedback and explicit instructions faithfully, especially corrections.
- Rewrite as a fresh, compact snapshot rather than appending onto a prior checkpoint. Compress already-completed work to one line per finished item (outcome, commit/key paths, and any constraint that still applies); drop superseded investigations, resolved trial-and-error logs, and obsolete command transcripts.
- Keep full detail for active work, pending jobs, unresolved errors, and active constraints.
- Do NOT mention this summarization request or that the context was compacted.
- Output only the checkpoint text: do not call any tool or take any other action.
