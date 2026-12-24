import { $, browser, expect } from '@wdio/globals';

export const libraryPage = () => $('[data-testid="library-page"]');
export const libraryDetail = () => $('[data-testid="library-detail"]');
export const librarySheet = () => $('.library-sheet[role="dialog"]');
export const libraryRow = (name: string) => $(`.library-row[data-name="${name}"]`);

/** Opens the Agents & skills page by its icon in the sidebar footer. */
export async function openLibrary(): Promise<void> {
  if (await libraryPage().isExisting()) return;
  await $('[data-action="library"]').click();
  await expect(libraryPage()).toBeDisplayed({ wait: 10_000 });
}

/** Closes the page by the same icon. */
export async function closeLibrary(): Promise<void> {
  if (!(await libraryPage().isExisting())) return;
  await $('[data-action="library"]').click();
  await libraryPage().waitForExist({ reverse: true });
}

/** The field labelled `label` in `scope`: each control is inside its label. */
export const field = (scope: ReturnType<typeof $>, label: string) =>
  scope.$(
    `.//label[span[normalize-space()="${label}"]]/*[self::input or self::select or self::textarea]`,
  );

/** Makes an item from the New menu, for one project or (no `project`) every one, and shows it. */
export async function newItem(kind: string, name: string, project?: string): Promise<void> {
  await libraryPage().$('button=New').click();
  await $(`//button[@role="menuitem"][normalize-space()="${kind}"]`).click();
  await field(librarySheet(), 'Name').setValue(name);
  if (project !== undefined) {
    await field(librarySheet(), 'For').selectByVisibleText(project);
  }
  await librarySheet().$('button=Create').click();
  await librarySheet().waitForExist({ reverse: true });
  await expect(libraryDetail().$('h2')).toHaveText(name);
}

/** Types over the text in the page's editor. */
export async function writeText(text: string): Promise<void> {
  const content = libraryDetail().$('.cm-content');
  await content.waitForDisplayed();
  await content.click();
  await browser.keys(['Control', 'a']);
  await browser.keys(text);
}

/** Saves, and waits until nothing is unsaved. */
export async function saveItem(): Promise<void> {
  const save = libraryDetail().$('button=Save');
  await save.waitForClickable();
  await save.click();
  await save.waitForExist({ reverse: true });
}

/** The classes of what can scroll on the page, apart from its list and its editor. */
export const otherScrollers = (): Promise<string[]> =>
  browser.execute(() =>
    [...document.querySelectorAll('.library-column, .library-column *')]
      .filter((element) => {
        const { overflowX, overflowY } = getComputedStyle(element);
        const canScroll = (overflow: string) => overflow === 'auto' || overflow === 'scroll';
        return (
          (canScroll(overflowY) && element.scrollHeight > element.clientHeight) ||
          (canScroll(overflowX) && element.scrollWidth > element.clientWidth)
        );
      })
      .filter((element) => !element.matches('.library-list, .cm-scroller'))
      .map((element) => element.className),
  );
