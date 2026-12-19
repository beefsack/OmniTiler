// Node shim for gi://Mtk (offline tests only): the Rectangle boxed
// type compat.ts constructs for frame-hint conversion. Field-init
// object form verified against headless GJS on Meta/Mtk 51.1.

export class Rectangle {
    x: number;
    y: number;
    width: number;
    height: number;

    constructor(init?: { x?: number; y?: number; width?: number; height?: number }) {
        this.x = init?.x ?? 0;
        this.y = init?.y ?? 0;
        this.width = init?.width ?? 0;
        this.height = init?.height ?? 0;
    }
}

const MtkDefault = { Rectangle };

export default MtkDefault;
