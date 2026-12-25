// A pane that appears by itself never takes the keyboard from a field outside the pane grid.
import { afterEach, describe, expect, it } from 'vitest';
import { paneMayTakeFocus } from './paneFocus';

afterEach(() => {
  document.body.innerHTML = '';
});

describe('paneMayTakeFocus', () => {
  it('lets a pane take focus from nothing, a button, or another pane’s field', () => {
    document.body.innerHTML = `
      <div class="sidebar"><button id="row">row</button></div>
      <div class="pane-grid"><textarea id="terminal"></textarea></div>`;
    expect(paneMayTakeFocus()).toBe(true);
    document.getElementById('row')?.focus();
    expect(paneMayTakeFocus()).toBe(true);
    document.getElementById('terminal')?.focus();
    expect(paneMayTakeFocus()).toBe(true);
  });

  it('never takes it from a text field outside the grid, such as the sidebar’s rename', () => {
    document.body.innerHTML = `
      <div class="sidebar"><input class="sidebar-rename" id="rename" /></div>
      <div class="pane-grid"></div>`;
    document.getElementById('rename')?.focus();
    expect(paneMayTakeFocus()).toBe(false);
  });
});
