import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import { api } from '../../lib/api';
import { connection } from '../../lib/connection';
import { callInsight, job } from './__fixtures__/insight';
import CallInsightPanel, { findJob, jobWords, moodPoints, notYet } from './CallInsightPanel';
import { installDomStubs } from './testing';

beforeAll(installDomStubs);
afterEach(() => {
  vi.restoreAllMocks();
  connection.state = { ...connection.state, control: false, topics: {} };
});

describe('CallInsightPanel', () => {
  it('shapes the mood line and the job state', () => {
    const pts = moodPoints(callInsight().affect);
    expect(pts[0]).toMatchObject({ line: 1, at: '0:03', emotion: 'frustration' });
    expect(pts.map((p) => p.line)).toEqual([1, 3, 5, 7, 9, 11]);
    expect(notYet(new Error('/api/insight/calls/x: HTTP 404'))).toBe(true);
    expect(notYet(new Error('HTTP 500'))).toBe(false);
    const jobs = [job({ id: 1, key: 'c1', status: 'dead', attempts: 5, last_error: 'boom' }), job({ id: 2, key: 'c1', status: 'running', attempts: 2 })];
    expect(findJob(jobs, 'c1')!.id).toBe(2);
    expect(jobWords(findJob(jobs, 'c1'))).toBe('Being analysed now (attempt 2 of 5)…');
    expect(jobWords(jobs[0])).toMatch(/failed after 5 attempts: boom/);
    expect(jobWords(undefined)).toMatch(/Waiting/);
  });

  it('shows the analysis, quality parts, issues, the reflection and decisions', async () => {
    connection.state = { ...connection.state, control: true };
    vi.spyOn(api, 'insightCall').mockResolvedValue(callInsight());
    const rpc = vi.spyOn(connection, 'rpc').mockResolvedValue({});
    render(<CallInsightPanel callId="call-004" />);
    expect(await screen.findByText(/arranged a manager callback/)).toBeInTheDocument();
    expect(screen.getByText('get a refund for a late delivery')).toBeInTheDocument();
    expect(screen.getByText('median answer delay 1.4 s (p95 2.9 s)')).toBeInTheDocument();
    expect(screen.getByText('line 3')).toBeInTheDocument();
    expect(screen.getByText('Manager to call back about the refund within 24 h')).toBeInTheDocument();
    expect(screen.getByText(/Decisions this call prompted \(2\)/)).toBeInTheDocument();
    expect(screen.getByRole('img', { name: /mood, line by line/ })).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Reflect again' }));
    await waitFor(() => expect(rpc).toHaveBeenCalledWith('insight.reflect', { call_id: 'call-004' }));
  });

  it('says the call is being analysed, with the job state', async () => {
    vi.spyOn(api, 'insightCall').mockRejectedValue(new Error('/api/insight/calls/c9: HTTP 404'));
    const jobs = vi.spyOn(api, 'jobs').mockResolvedValue({ jobs: [job({ id: 7, key: 'c9', status: 'queued', attempts: 0, finished_at_ms: null })], stats: {} });
    render(<CallInsightPanel callId="c9" />);
    expect(await screen.findByText('Being analysed…')).toBeInTheDocument();
    await waitFor(() => expect(screen.getByRole('status', { name: '' })).toHaveTextContent(/Queued: it runs in a moment/));
    expect(jobs).toHaveBeenCalledWith({ kind: 'insight.analyze', limit: 200 });
  });

  it('says when no analysis job exists for the call', async () => {
    vi.spyOn(api, 'insightCall').mockRejectedValue(new Error('/api/insight/calls/c8: HTTP 404'));
    vi.spyOn(api, 'jobs').mockResolvedValue({ jobs: [], stats: {} });
    render(<CallInsightPanel callId="c8" />);
    expect(await screen.findByText('Not analysed')).toBeInTheDocument();
    expect(screen.getByText(/No analysis job is queued/)).toBeInTheDocument();
  });
});
