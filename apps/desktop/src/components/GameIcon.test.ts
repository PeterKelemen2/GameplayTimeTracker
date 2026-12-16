import { mount } from '@vue/test-utils'
import { describe, expect, it, vi } from 'vitest'
import GameIcon from './GameIcon.vue'

vi.mock('@tauri-apps/api/core', () => ({
  convertFileSrc: (path: string) => `asset://localhost/${path}`,
}))

describe('GameIcon', () => {
  it('shows the stored icon through the asset protocol, hidden from screen readers', () => {
    const wrapper = mount(GameIcon, {
      props: { name: 'Hades', file: '/images/g1/icon.0123abcd.png' },
    })
    const img = wrapper.get('img')
    expect(img.attributes('src')).toBe('asset://localhost//images/g1/icon.0123abcd.png')
    expect(img.attributes('alt')).toBe('')
    expect(wrapper.attributes('aria-hidden')).toBe('true')
    expect(wrapper.text()).toBe('')
  })

  it('shows the initial when the game has no icon', () => {
    const wrapper = mount(GameIcon, { props: { name: 'hades', file: null } })
    expect(wrapper.find('img').exists()).toBe(false)
    expect(wrapper.text()).toBe('H')
  })

  it('falls back to the initial when the image does not load, and tries again for a new file', async () => {
    const wrapper = mount(GameIcon, {
      props: { name: 'Hades', file: '/images/g1/icon.0123abcd.png' },
    })
    await wrapper.get('img').trigger('error')
    expect(wrapper.find('img').exists()).toBe(false)
    expect(wrapper.text()).toBe('H')

    await wrapper.setProps({ file: '/images/g1/icon.89abcdef.png' })
    expect(wrapper.get('img').attributes('src')).toBe(
      'asset://localhost//images/g1/icon.89abcdef.png',
    )
  })
})
