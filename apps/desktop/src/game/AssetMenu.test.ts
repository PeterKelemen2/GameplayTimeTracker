import { mount } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import AssetMenu from './AssetMenu.vue'

const ITEMS = [
  { id: 'one', label: 'First action' },
  { id: 'two', label: 'Second action', disabled: true },
  { id: 'three', label: 'Third action' },
]

let wrapper: ReturnType<typeof mountMenu>
function mountMenu(props: Record<string, unknown> = {}) {
  return mount(AssetMenu, {
    props: { label: 'Do something', items: ITEMS, ...props },
    attachTo: document.body,
  })
}
beforeEach(() => {
  wrapper = mountMenu()
})
afterEach(() => wrapper.unmount())

const trigger = () => wrapper.get('button[aria-haspopup="menu"]')
const items = () => wrapper.findAll('[role="menuitem"]')
const focusedLabel = () => document.activeElement?.textContent?.trim()

describe('AssetMenu', () => {
  it('is closed until the button is clicked, and says so to assistive technology', async () => {
    expect(wrapper.find('[role="menu"]').exists()).toBe(false)
    expect(trigger().attributes('aria-expanded')).toBe('false')
    await trigger().trigger('click')
    expect(trigger().attributes('aria-expanded')).toBe('true')
    expect(wrapper.get('[role="menu"]').attributes('aria-label')).toBe('Do something')
    expect(trigger().attributes('aria-controls')).toBe(
      wrapper.get('[role="menu"]').attributes('id'),
    )
    expect(items().map((i) => i.text())).toEqual(['First action', 'Second action', 'Third action'])
  })

  it('puts the focus on the first enabled item when it opens', async () => {
    await trigger().trigger('click')
    expect(focusedLabel()).toBe('First action')
  })

  it('emits the id of the item that is clicked, then closes and gives the focus back', async () => {
    await trigger().trigger('click')
    await items()[2]!.trigger('click')
    expect(wrapper.emitted('select')).toEqual([['three']])
    expect(wrapper.find('[role="menu"]').exists()).toBe(false)
    expect(document.activeElement).toBe(trigger().element)
  })

  it('does not select a disabled item', async () => {
    await trigger().trigger('click')
    expect(items()[1]!.attributes('disabled')).toBeDefined()
    await items()[1]!.trigger('click')
    expect(wrapper.emitted('select')).toBeUndefined()
  })

  it('moves with the arrow keys, skipping disabled items, and wraps around', async () => {
    await trigger().trigger('click')
    const menu = wrapper.get('[role="menu"]')
    await menu.trigger('keydown', { key: 'ArrowDown' })
    expect(focusedLabel()).toBe('Third action')
    await menu.trigger('keydown', { key: 'ArrowDown' })
    expect(focusedLabel()).toBe('First action')
    await menu.trigger('keydown', { key: 'ArrowUp' })
    expect(focusedLabel()).toBe('Third action')
    await menu.trigger('keydown', { key: 'Home' })
    expect(focusedLabel()).toBe('First action')
    await menu.trigger('keydown', { key: 'End' })
    expect(focusedLabel()).toBe('Third action')
  })

  it('opens with the arrow keys from the button: Down on the first item, Up on the last', async () => {
    await trigger().trigger('keydown', { key: 'ArrowDown' })
    expect(focusedLabel()).toBe('First action')
    await wrapper.get('[role="menu"]').trigger('keydown', { key: 'Escape' })
    await trigger().trigger('keydown', { key: 'ArrowUp' })
    expect(focusedLabel()).toBe('Third action')
  })

  it('closes with Escape and puts the focus back on the button', async () => {
    await trigger().trigger('click')
    await wrapper.get('[role="menu"]').trigger('keydown', { key: 'Escape' })
    expect(wrapper.find('[role="menu"]').exists()).toBe(false)
    expect(document.activeElement).toBe(trigger().element)
    expect(wrapper.emitted('select')).toBeUndefined()
  })

  it('closes when the button is clicked again, and on a click outside', async () => {
    await trigger().trigger('click')
    await trigger().trigger('click')
    expect(wrapper.find('[role="menu"]').exists()).toBe(false)

    await trigger().trigger('click')
    document.body.dispatchEvent(new Event('pointerdown', { bubbles: true }))
    await wrapper.vm.$nextTick()
    expect(wrapper.find('[role="menu"]').exists()).toBe(false)
  })

  it('stays open for a click inside it', async () => {
    await trigger().trigger('click')
    wrapper.get('[role="menu"]').element.dispatchEvent(new Event('pointerdown', { bubbles: true }))
    await wrapper.vm.$nextTick()
    expect(wrapper.find('[role="menu"]').exists()).toBe(true)
  })

  it('closes when the focus moves outside of it', async () => {
    const outside = document.createElement('button')
    document.body.append(outside)
    await trigger().trigger('click')
    items()[0]!.element.dispatchEvent(
      new FocusEvent('focusout', { bubbles: true, relatedTarget: outside }),
    )
    await wrapper.vm.$nextTick()
    expect(wrapper.find('[role="menu"]').exists()).toBe(false)
    outside.remove()
  })

  it('does not open while it is disabled', async () => {
    wrapper.unmount()
    wrapper = mountMenu({ disabled: true })
    expect(trigger().attributes('disabled')).toBeDefined()
    await trigger().trigger('click')
    expect(wrapper.find('[role="menu"]').exists()).toBe(false)
  })
})
