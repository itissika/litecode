type ProcessToolBucket = "bash" | "edit" | "tool";

function stripServerPrefix(name: string): string {
  const dot = name.indexOf(".");
  return dot > 0 && dot < name.length - 1 ? name.slice(dot + 1) : name;
}

/** Classify a tool call for ProcessGroup header bucketing. */
export function processToolBucket(name: string): ProcessToolBucket | null {
  if (name.startsWith("subagent.") || name.startsWith("subagent_")) return null;
  if (name.startsWith("todo.") || name.startsWith("plan.")) return null;
  const bare = stripServerPrefix(name);
  if (bare === "exec_command" || bare === "exec") return "bash";
  if (bare === "edit" || bare === "apply_edits") return "edit";
  if (
    bare === "todo" ||
    bare === "todo_write" ||
    bare === "plan" ||
    bare === "plan_create" ||
    bare === "plan_finish"
  ) {
    return null;
  }
  return "tool";
}
