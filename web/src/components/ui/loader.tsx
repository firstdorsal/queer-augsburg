import type { ComponentChildren, JSX } from "preact";
import { useId } from "preact/hooks";
import { cn } from "./cn";

const spinnerSizes = { xs: "size-4", sm: "size-[18px]", md: "size-[36px]", lg: "size-[64px]" };

interface SpinnerProps {
    readonly size?: keyof typeof spinnerSizes;
    readonly className?: string;
}

export const Spinner = ({ size = "sm", className }: SpinnerProps) => (
    <span
        className={cn(
            "relative inline-block rounded-full border-[3px] border-ui-loader-ring",
            spinnerSizes[size],
            className
        )}
    >
        <span className="absolute inset-[-3px] animate-spin rounded-full border-[3px] border-transparent border-t-ui-loader-rotor [animation-duration:0.6s]" />
    </span>
);

interface LoaderProps extends SpinnerProps {
    readonly content?: ComponentChildren;
    readonly style?: JSX.CSSProperties;
}

export const Loader = ({ size, content, className, style }: LoaderProps) => {
    const contentId = useId();
    return (
        <div
            className={cn("inline-flex items-start", className)}
            style={style}
            role="status"
            // Named by what it says ("Link wird geprüft …"), as rsuite did; "Lädt" only without text.
            aria-labelledby={content ? contentId : undefined}
            aria-label={content ? undefined : "Lädt"}
        >
            <Spinner size={size} />
            {content && (
                <span id={contentId} className="ml-3 text-xs leading-[1.5]">
                    {content}
                </span>
            )}
        </div>
    );
};
