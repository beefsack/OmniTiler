// Offline GioUnix fake: DesktopAppInfo.new probes are recorded in
// gjsFake.pagerSettingsProbes so pager ordering tests can prove
// GioUnix-first resolution with Gio fallback. Presence is driven by
// gjsFake.pagerSettingsUnixDesktop (null = not installed there).
import { gjsFake } from "./state";

class FakeDesktopAppInfo {
    constructor(private readonly id: string) {}

    launch(uris: string[], _context: unknown): boolean {
        gjsFake.pagerSettingsLaunches.push({ id: this.id, uris: [...uris] });
        return gjsFake.pagerSettingsLaunchResult;
    }
}

function fakeDesktopAppInfoNew(id: string): FakeDesktopAppInfo | null {
    gjsFake.pagerSettingsProbes.push("gio-unix");
    return gjsFake.pagerSettingsUnixDesktop === id ? new FakeDesktopAppInfo(id) : null;
}

const GioUnixDefault = {
    DesktopAppInfo: Object.assign(fakeDesktopAppInfoNew, {
        new: fakeDesktopAppInfoNew,
    }),
};

export default GioUnixDefault;
