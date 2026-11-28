/**
 * The control that had the focus when a request began. It is disabled while the request runs,
 * and Chrome then moves the focus to the body; once the request ends without replacing the
 * control, it gets the focus back, so keyboard and screen-reader users keep their place.
 */
export class RememberedFocus {
    private control: HTMLElement | null = null;

    /** Remembers the focused control when it lies inside `container` (a component's base). */
    remember = (container: unknown): void => {
        const active = document.activeElement;
        this.control =
            active instanceof HTMLElement && container instanceof Node && container.contains(active)
                ? active
                : null;
    };

    /** Forgets the control, e.g. when another control takes the focus on purpose. */
    forget = (): void => {
        this.control = null;
    };

    /** Whether the focus is lost (nowhere or on the body) or still on the remembered control. */
    isLost = (): boolean => {
        const active = document.activeElement;
        return active === null || active === document.body || active === this.control;
    };

    /**
     * Gives the focus back to the remembered control, then forgets it. Only when the focus was
     * lost, never away from where the member moved it, and only to a control still on the page
     * and enabled again.
     */
    restore = (): void => {
        const control = this.control;
        const lost = this.isLost();
        this.control = null;
        if (lost && control?.isConnected && !(control as HTMLButtonElement).disabled) {
            control.focus();
        }
    };
}
