import {
  ArrowsMerge,
  ArrowsSplit,
  Brain,
  ChatsCircle,
  FlagCheckered,
  Function as FunctionIcon,
  GearSix,
  GitBranch,
  HandWaving,
  Lightning,
  PhoneX,
  Signpost,
  type IconProps,
  type Icon,
} from '@phosphor-icons/react';

const GLYPHS: Record<string, Icon> = {
  'hand-waving': HandWaving,
  signpost: Signpost,
  'phone-x': PhoneX,
  'flag-checkered': FlagCheckered,
  'chats-circle': ChatsCircle,
  'git-branch': GitBranch,
  'arrows-split': ArrowsSplit,
  'arrows-merge': ArrowsMerge,
  brain: Brain,
  gears: GearSix,
  function: FunctionIcon,
  lightning: Lightning,
};

/** These three are drawn top to bottom: turned, they read as a flow does, left to right. */
const TURN: Record<string, number> = { 'git-branch': 90, 'arrows-split': -90, 'arrows-merge': -90 };

/** A flow element's glyph (by the classic app's icon name), filled. */
export function Glyph({ name, size = 16, weight = 'fill', className }: { name: string; size?: number; weight?: IconProps['weight']; className?: string }) {
  const C = GLYPHS[name] ?? ChatsCircle;
  const turn = TURN[name];
  const icon = <C size={size} weight={weight} className={className} aria-hidden />;
  return turn ? (
    <span className="inline-flex" style={{ transform: `rotate(${turn}deg)` }} aria-hidden>
      {icon}
    </span>
  ) : (
    icon
  );
}
