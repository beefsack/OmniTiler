// Values from gnome-shell src/shell-action-modes.h (NORMAL=1<<0).
const ActionMode = {
    NONE: 0,
    NORMAL: 1,
    OVERVIEW: 2,
    LOCK_SCREEN: 4,
    UNLOCK_SCREEN: 8,
    LOGIN_SCREEN: 16,
    SYSTEM_MODAL: 32,
    LOOKING_GLASS: 64,
    POPUP: 128,
    ALL: -1,
} as const;

const ShellDefault = { ActionMode };

export default ShellDefault;
