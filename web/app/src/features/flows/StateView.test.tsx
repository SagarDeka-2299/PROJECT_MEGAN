import { fireEvent, render, screen } from '@testing-library/react';
import example from './example.fixture.json';
import StateView from './StateView';

beforeAll(() => {
  (globalThis as any).ResizeObserver ??= class {
    observe() {}
    unobserve() {}
    disconnect() {}
  };
  (globalThis as any).DOMMatrixReadOnly ??= class {
    m22 = 1;
  };
});

describe('StateView', () => {
  it('says when a call follows no flow', () => {
    render(<StateView events={[]} flow={null} />);
    expect(screen.getByText('Open conversation')).toBeInTheDocument();
  });

  it('shows where the call is, and what it learned', () => {
    const events = [
      { t: 1200, type: 'state_changed', data: { from: 'acknowledge', to: 'get_details', reason: 'They have a minute' } },
      { t: 2400, type: 'state_variable_set', data: { name: 'first_name', value: 'Sam' } },
    ];
    render(<StateView events={events} flow={example} />);
    expect(screen.getAllByText('Get details').length).toBeGreaterThan(1); // the disc's label and the "now" card
    fireEvent.click(screen.getByRole('tab', { name: 'Variables' }));
    expect(screen.getByText('Sam')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('tab', { name: 'Path' }));
    expect(screen.getByText('They have a minute')).toBeInTheDocument();
  });
});
