// Offline GioUnix fake: DesktopAppInfo.new probes are recorded in
// gjsFake.pagerSettingsProbes so pager ordering tests can prove
// GioUnix-first resolution with Gio fallback. Presence is driven by
// gjsFake.pagerSettingsUnixDesktop (null = not installed there).
// pagerSettingsUnixMember false hides the DesktopAppInfo member;
// pagerSettingsUnixThrows makes the lookup throw instead.
import { gjsFake } from "./state";

class FakeDesktopAppInfo {
    constructor(private readonly id: string) {}

    launch(uris: string[], _context: unknown): boolean {
        if (gjsFake.pagerSettingsLaunchThrows) {
            throw new Error("gio-unix launch failed");
        }
        gjsFake.pagerSettingsLaunches.push({ id: this.id, uris: [...uris] });
        return gjsFake.pagerSettingsLaunchResult;
    }
}

// Method form (not a detached function) so `this` stays the
// DesktopAppInfo holder, as with the real GI constructor.
const desktopAppInfo = {
    new(id: string): FakeDesktopAppInfo | null {
        gjsFake.pagerSettingsProbes.push("gio-unix");
        if (gjsFake.pagerSettingsUnixThrows) {
            throw new Error("gio-unix lookup failed");
        }
        return gjsFake.pagerSettingsUnixDesktop === id ? new FakeDesktopAppInfo(id) : null;
    },
};

const GioUnixDefault = {
    get DesktopAppInfo() {
        return gjsFake.pagerSettingsUnixMember ? desktopAppInfo : undefined;
    },
};

export default GioUnixDefault;
