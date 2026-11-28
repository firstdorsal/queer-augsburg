// @vitest-environment happy-dom
import { h, render, type VNode } from "preact";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { QaClient } from "../api";
import { button, click, mount, testG, unmountAll } from "../testDom";
import AdminCreateMember, { LOGIN_EMAIL_OUTCOME } from "./AdminCreateMember";
import type { ToastOptions } from "./ui";

const toasts = vi.hoisted(() => ({ push: vi.fn() }));
vi.mock("./ui", async (importOriginal) => ({
    ...(await importOriginal<typeof import("./ui")>()),
    toaster: { push: toasts.push, remove: vi.fn() }
}));

const client = { admin_create_member: vi.fn() };

/** The type, header and text of the one toast the board got, and how long it shows (ms). */
const toast = () => {
    expect(toasts.push).toHaveBeenCalledOnce();
    const [message, options] = toasts.push.mock.calls[0] as [
        VNode<{ type: string; header: string; closable?: boolean }>,
        ToastOptions
    ];
    const box = document.createElement("div");
    render(message, box);
    const { type, header, closable } = message.props;
    return { type, header, closable, text: box.textContent ?? "", duration: options.duration };
};

beforeEach(() => {
    vi.clearAllMocks();
});

afterEach(async () => {
    await unmountAll();
});

const create = async () => {
    await mount(h(AdminCreateMember, { g: testG({ qaClient: client as unknown as QaClient }) }));
    await click(button("Mitglied erstellen"));
};

describe("creating a member", () => {
    it("says that the member can log in with the contact address", async () => {
        client.admin_create_member.mockResolvedValue({
            ok: true,
            user_id: "u9",
            login_email: "Set"
        });
        await create();
        expect(toast()).toEqual({
            type: "success",
            header: "Mitglied erstellt",
            closable: true,
            text: expect.stringContaining(LOGIN_EMAIL_OUTCOME.Set.text),
            duration: 10_000
        });
    });

    it.each(["Taken", "Unusable"] as const)(
        "warns that the member has no login email yet (%s)",
        async (login_email) => {
            client.admin_create_member.mockResolvedValue({ ok: true, user_id: "u9", login_email });
            await create();
            const shown = toast();
            expect(shown.type).toBe("warning");
            expect(shown.header).toBe("Mitglied erstellt");
            expect(shown.text).toContain(LOGIN_EMAIL_OUTCOME[login_email].text);
            expect(shown.text).toContain("noch keine Anmelde-E-Mail-Adresse");
            expect(shown.text).toContain("von der Vereinsverwaltung gesetzt werden");
        }
    );

    // The toaster stops its time only under a mouse, and no other page shows this.
    it.each(["Taken", "Unusable"] as const)(
        "keeps that warning until the board closes it (%s)",
        async (login_email) => {
            client.admin_create_member.mockResolvedValue({ ok: true, user_id: "u9", login_email });
            await create();
            const shown = toast();
            expect(shown.duration).toBe(0);
            expect(shown.closable).toBe(true);
        }
    );

    it("tells the three outcomes apart", () => {
        const texts = Object.values(LOGIN_EMAIL_OUTCOME).map((outcome) => outcome.text);
        expect(new Set(texts).size).toBe(3);
    });

    it("shows the server's text when nothing was created", async () => {
        client.admin_create_member.mockResolvedValue({ ok: false, message: "Datenbankfehler" });
        await create();
        expect(toast()).toEqual({
            type: "error",
            header: "Fehler beim Erstellen",
            closable: true,
            text: expect.stringContaining("Datenbankfehler"),
            duration: 10_000
        });
    });
});
