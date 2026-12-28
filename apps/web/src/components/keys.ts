/*
 * Key functions for `<For keyed>`. Every list of the design system uses one, so it keeps its
 * elements, with their focus and typed text, when new objects with the same keys arrive.
 */
export const byId = (item: { id: string }) => item.id
export const byValue = (item: { value: string }) => item.value
