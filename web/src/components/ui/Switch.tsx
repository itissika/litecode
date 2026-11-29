import type {
  ButtonHTMLAttributes,
  MouseEvent,
  ReactNode,
} from "react";

export interface SwitchProps
  extends Omit<
    ButtonHTMLAttributes<HTMLButtonElement>,
    "onChange" | "onClick" | "type" | "role" | "aria-checked"
  > {
  checked: boolean;
  onChange: (checked: boolean) => void;
  /** Optional icon shown inside the track when on. */
  onIcon?: ReactNode;
  /** Optional icon shown inside the track when off. */
  offIcon?: ReactNode;
  onClick?: (event: MouseEvent<HTMLButtonElement>) => void;
}

/** Minimal switch: circular icon knob on a line; only the line changes color. */
export function Switch({
  checked,
  onChange,
  onIcon,
  offIcon,
  disabled,
  className,
  onClick,
  ...rest
}: SwitchProps) {
  const icon = checked ? onIcon : offIcon;
  return (
    <button
      {...rest}
      type="button"
      role="switch"
      aria-checked={checked}
      disabled={disabled}
      className={`ui-switch${checked ? " is-on" : ""}${className ? ` ${className}` : ""}`}
      onClick={(event) => {
        onClick?.(event);
        if (!event.defaultPrevented) onChange(!checked);
      }}
    >
      <span className="ui-switch-knob" aria-hidden>
        {icon ? <span className="ui-switch-icon">{icon}</span> : null}
      </span>
    </button>
  );
}
