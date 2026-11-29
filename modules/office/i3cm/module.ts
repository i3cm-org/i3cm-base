// Module `office`: opens files of objects in an online office (Collabora Online, ONLYOFFICE, …)
// through the kernel's WOPI host. No types and no rights of its own: opening needs the right to
// read (view) or write (edit) the object's content, checked by the kernel on every call.
export const module = { name: "office", requires: ["base"] };
export const rooms: string[] = [];
