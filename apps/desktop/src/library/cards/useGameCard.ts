// What the three library cards share: the same props, the live clock of the game and the Play action. A card is
// only a layout; it never reads the core itself.
import { computed, useId } from 'vue'
import { formatDuration, formatRelative } from '../../format'
import { usePlay } from '../../game/usePlay'
import type { GameSummary } from '../../models'
import { useGameClock } from '../../stores/playtime'

/** The props of every card component, so the library view can swap one for another. */
export interface GameCardProps {
  game: GameSummary
  /** The time (Unix epoch milliseconds) that "last played" is measured against. */
  now: number
}

export function useGameCard(props: Readonly<GameCardProps>) {
  const { running, elapsedSeconds, totalWithRunning } = useGameClock(
    () => props.game.id,
    () => props.game.total_seconds,
  )
  const playtime = computed(() => formatDuration(totalWithRunning.value))
  const lastPlayed = computed(() =>
    running.value ? 'now' : formatRelative(props.game.last_played_at, props.now),
  )

  // Play. The page sends only the game's id: the core picks the default launch config and asks any confirmation in
  // a native dialog (ADR 0018). A failure shows on the card; the game page has the Locate… flow for a moved program.
  const playing = usePlay(() => props.game.id)
  const playErrorId = useId()
  const play = (): void => void playing.play()

  return { running, elapsedSeconds, playtime, lastPlayed, playing, playErrorId, play }
}
