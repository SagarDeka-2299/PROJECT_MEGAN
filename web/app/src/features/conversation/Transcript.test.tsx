import { fireEvent, render, screen } from '@testing-library/react';
import { vi } from 'vitest';
import type { Line } from './fold';
import { Transcript } from './Transcript';

vi.mock('../audio/clip', () => ({ playClip: vi.fn(() => Promise.resolve(true)) }));
import { playClip } from '../audio/clip';

const lines: Line[] = [
  { id: 1, who: 'user', text: 'I was thinking', fromMs: 0, toMs: 900 },
  { id: 2, who: 'vesper', text: 'Mm-hmm.', phrase: 'backchannel', fromMs: 950, toMs: 950 },
  { id: 3, who: 'user', text: 'about Tuesday', fromMs: 1500, toMs: 2000 },
  { id: 4, who: 'vesper', text: 'Tuesday works. At what time', interrupted: true, cached: { route: 'as_context', score: 0.81 }, fromMs: 2600, toMs: 4000 },
  { id: 5, who: 'user', text: 'yeah', aside: true, fromMs: 3000, toMs: 3000, heard: { score: 0.87, audio: '/voice/fillers/2.wav' } },
  { id: 6, who: 'user', text: 'wait', aside: true, floating: true, fromMs: 3500, toMs: 3500 },
  { id: 7, who: 'agent', text: 'event · Taxi here' },
];

describe('Transcript', () => {
  it('shows both voices and their fillers in one ordered list, each marked', () => {
    render(<Transcript lines={lines} />);
    const items = screen.getAllByRole('listitem');
    expect(items.map((li) => li.textContent?.replace(/\s+/g, ' ').trim())).toEqual([
      expect.stringContaining('I was thinking'),
      expect.stringContaining('Mm-hmm.'),
      expect.stringContaining('about Tuesday'),
      expect.stringContaining('Tuesday works'),
      expect.stringContaining('yeah'),
      expect.stringContaining('wait'),
      expect.stringContaining('Agent'),
    ]);
    expect(screen.getByText('backchannel')).toBeInTheDocument();
    expect(screen.getByText('filler heard (0.87)')).toBeInTheDocument();
    expect(screen.getByText('cut off')).toBeInTheDocument();
    expect(screen.getByText('cache as context 0.81')).toBeInTheDocument();
    expect(screen.getAllByText('said over VESPER')).toHaveLength(1);
  });

  it('plays a filler’s sound on click', () => {
    render(<Transcript lines={lines} />);
    fireEvent.click(screen.getByRole('button', { name: /filler “yeah”.*hear it/ }));
    expect(playClip).toHaveBeenCalledWith(expect.stringContaining('/voice/fillers/2.wav'), expect.any(Function));
  });

  it('seeks to a line and marks the one playing', () => {
    const onSeek = vi.fn();
    render(<Transcript lines={lines} onSeek={onSeek} activeId={3} />);
    fireEvent.click(screen.getByRole('button', { name: /Caller at 0:02: play from here/ }));
    expect(onSeek).toHaveBeenCalledWith(1500);
    expect(screen.getByRole('button', { name: /Caller at 0:02/ })).toHaveAttribute('aria-current', 'true');
    fireEvent.click(screen.getByRole('button', { name: /VESPER backchannel “Mm-hmm.” at 0:01: play from here/ }));
    expect(onSeek).toHaveBeenCalledWith(950);
  });

  it('streams words heard and the reply’s tokens with a caret', () => {
    const { container } = render(<Transcript lines={[lines[0], { id: 9, who: 'vesper', text: 'Sure.' }]} live={{ hearing: '', tokens: 'What time', speaking: true, upcomingId: 10 }} />);
    expect(screen.getByText('What time')).toBeInTheDocument();
    expect(container.querySelector('.caret')).not.toBeNull();
    render(<Transcript lines={[]} live={{ hearing: 'when do', tokens: '', speaking: false, upcomingId: 1 }} />);
    expect(screen.getByText('when do')).toHaveClass('italic');
  });

  it('says so when nothing was said', () => {
    render(<Transcript lines={[]} empty={{ title: 'No words', text: 'Nothing was said.' }} />);
    expect(screen.getByText('No words')).toBeInTheDocument();
  });
});
