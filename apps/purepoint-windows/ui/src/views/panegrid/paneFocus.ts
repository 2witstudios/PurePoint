// When a pane may take the keyboard by itself (a terminal or chat that appears, or whose pane
// becomes the focused one): never from a text field outside the pane grid. An agent's pane
// appears once the status stream delivers the agent, which can be while the person types a new
// name in the sidebar or a filter in a dialog; taking focus then would end that field (the
// sidebar's rename commits on blur) and send the rest of the typing to the agent.

/** Whether `element` takes typed text. */
function takesText(element: Element): boolean {
  if (element instanceof HTMLTextAreaElement || element instanceof HTMLSelectElement) return true;
  if (element instanceof HTMLInputElement) {
    return !['button', 'checkbox', 'radio', 'range', 'submit', 'reset', 'color', 'file'].includes(
      element.type,
    );
  }
  return element instanceof HTMLElement && element.isContentEditable;
}

/** Whether a pane may move the keyboard focus to itself now. */
export function paneMayTakeFocus(doc: Document = document): boolean {
  const active = doc.activeElement;
  if (active === null || active === doc.body || !takesText(active)) return true;
  // Another pane's field (a terminal's or a chat's): moving between panes is the grid's own.
  return active.closest('.pane-grid') !== null;
}
