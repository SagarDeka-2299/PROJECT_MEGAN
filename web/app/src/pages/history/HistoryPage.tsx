import { EmptyState } from '../../components/ui';

/** The History page (placeholder until it is built). */
export default function HistoryPage({ parts }: { parts: string[] }) {
  void parts;
  return <EmptyState title="History">This page is being built.</EmptyState>;
}
