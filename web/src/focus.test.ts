// @vitest-environment happy-dom
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { RememberedFocus } from "./focus";

let page: HTMLElement;
let control: HTMLButtonElement;
let elsewhere: HTMLButtonElement;
let remembered: RememberedFocus;

beforeEach(() => {
    page = document.createElement("div");
    control = document.createElement("button");
    page.append(control);
    elsewhere = document.createElement("button");
    document.body.append(page, elsewhere);
    remembered = new RememberedFocus();
});

afterEach(() => {
    page.remove();
    elsewhere.remove();
});

/** What Chrome does when the focused control gets disabled: the focus goes to the body.
 * (happy-dom keeps it on a disabled control and ignores its blur().) */
const loseFocus = () => {
    document.body.focus();
    expect(document.activeElement).toBe(document.body);
};

describe("a remembered control", () => {
    it("gets the focus back when it was lost", () => {
        control.focus();
        remembered.remember(page);
        loseFocus();
        expect(remembered.isLost()).toBe(true);
        remembered.restore();
        expect(document.activeElement).toBe(control);
    });

    it("counts as lost while it still has the focus", () => {
        control.focus();
        remembered.remember(page);
        expect(remembered.isLost()).toBe(true);
    });

    it("never pulls the focus from where the member moved it", () => {
        control.focus();
        remembered.remember(page);
        elsewhere.focus();
        expect(remembered.isLost()).toBe(false);
        remembered.restore();
        expect(document.activeElement).toBe(elsewhere);
    });

    it("is not focused while still disabled", () => {
        control.focus();
        remembered.remember(page);
        control.disabled = true;
        loseFocus();
        remembered.restore();
        expect(document.activeElement).toBe(document.body);
    });

    it("is not focused once it left the page", () => {
        control.focus();
        remembered.remember(page);
        loseFocus();
        control.remove();
        remembered.restore();
        expect(document.activeElement).toBe(document.body);
    });

    it("is forgotten after a restore, and by forget", () => {
        control.focus();
        remembered.remember(page);
        loseFocus();
        remembered.restore();
        loseFocus();
        remembered.restore();
        expect(document.activeElement).toBe(document.body);

        control.focus();
        remembered.remember(page);
        loseFocus();
        remembered.forget();
        remembered.restore();
        expect(document.activeElement).toBe(document.body);
    });
});

describe("what is remembered", () => {
    it("only a control inside the component", () => {
        elsewhere.focus();
        remembered.remember(page);
        loseFocus();
        remembered.restore();
        expect(document.activeElement).toBe(document.body);
    });

    it("nothing without a rendered component", () => {
        control.focus();
        remembered.remember(undefined);
        loseFocus();
        remembered.restore();
        expect(document.activeElement).toBe(document.body);
    });
});
