import type { JSX } from "preact";
import { forwardRef } from "preact/compat";
import { cn } from "./cn";
import { useFieldLink } from "./form";
import { inputVariants } from "./input";

interface CodeInputProps
    extends Omit<
        JSX.InputHTMLAttributes<HTMLInputElement>,
        "size" | "className" | "type" | "inputMode" | "autoComplete" | "onInput" | "onChange"
    > {
    readonly className?: string;
    /** The code without spaces. */
    readonly onValueChange: (code: string) => void;
}

/**
 * A field for a one-time code (the Authenticator-App's): a phone shows its number pad and
 * offers a code it received, and spaces (apps show "123 456") are removed as they are typed or
 * pasted. Text, not a number field, which would drop leading zeros.
 */
export const CodeInput = forwardRef<HTMLInputElement, CodeInputProps>(function CodeInput(
    { className, onValueChange, ...props },
    ref
) {
    const fieldLink = useFieldLink();
    return (
        <input
            {...fieldLink}
            {...props}
            ref={ref}
            type="text"
            inputMode="numeric"
            autoComplete="one-time-code"
            spellcheck={false}
            className={cn(inputVariants(), className)}
            onInput={(event) => {
                const field = event.currentTarget;
                const code = field.value.replace(/\s/g, "");
                // Also when the state does not change ("123" and a space): the field shows it.
                if (code !== field.value) field.value = code;
                onValueChange(code);
            }}
        />
    );
});
