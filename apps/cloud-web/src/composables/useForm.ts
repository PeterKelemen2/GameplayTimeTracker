// The state that every form shares: a busy flag, the message of each invalid field, one message for the whole
// form, and the focus. A failed submit moves the focus to the first invalid field, so a keyboard or screen reader
// user lands on the problem; the messages are `role="alert"`, so they are announced.
import { nextTick, ref } from 'vue'
import { isApiError, type ApiError } from '../api/client'
import { describeError, FIELD_OF_CODE, fieldMessage } from '../messages'

export type FieldMessages = Record<string, string>

export function useForm(fieldNames: readonly string[]) {
  const formRef = ref<HTMLFormElement | null>(null)
  const busy = ref(false)
  const errors = ref<FieldMessages>({})
  const formError = ref<string | null>(null)
  /** The API error of the last submit, for a page that reacts to a code. */
  const lastError = ref<ApiError | null>(null)

  function focusProblem(): void {
    void nextTick(() => {
      formRef.value?.querySelector<HTMLElement>('[aria-invalid="true"]')?.focus()
    })
  }

  /** Shows messages that the page found itself. */
  function invalid(fields: FieldMessages, general: string | null = null): void {
    errors.value = fields
    formError.value = general
    focusProblem()
  }

  /** Shows an error of the API: the invalid fields next to their inputs, everything else for the whole form. */
  function present(error: ApiError): void {
    const fields: FieldMessages = {}
    const general: string[] = []
    if (error.code === 'validation.failed' && error.details !== null) {
      for (const [field, code] of Object.entries(error.details)) {
        const message = fieldMessage(field, code)
        // A field that no input of this form shows must not lose its message.
        if (fieldNames.includes(field)) fields[field] = message
        else general.push(message)
      }
    } else {
      const field = FIELD_OF_CODE[error.code]
      const message = describeError(error)
      if (field !== undefined && fieldNames.includes(field)) fields[field] = message
      else general.push(message)
    }
    invalid(fields, general.length > 0 ? general.join(' ') : null)
  }

  function clear(): void {
    errors.value = {}
    formError.value = null
  }

  /** Runs `task`. It answers `false` when the task threw an API error (shown) or a second submit was refused. */
  async function submit(task: () => Promise<void>): Promise<boolean> {
    if (busy.value) return false
    busy.value = true
    clear()
    lastError.value = null
    try {
      await task()
      return true
    } catch (thrown) {
      if (!isApiError(thrown)) throw thrown
      lastError.value = thrown
      present(thrown)
      return false
    } finally {
      busy.value = false
    }
  }

  return { formRef, busy, errors, formError, lastError, invalid, present, clear, submit }
}
