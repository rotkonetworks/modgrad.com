// Where the trials views get their data: the server, or the built-in sample when the hash has fixture=1.
import { api, ApiError } from '@/logic/account';
import type { TrialDetail, TrialsList } from '@/logic/trials';

export async function loadTrials(fixture: boolean): Promise<TrialsList> {
  if (fixture) return (await import('@/logic/trials.fixture')).fixtureList;
  return api.trials();
}
export async function loadTrial(id: string, fixture: boolean): Promise<TrialDetail> {
  if (fixture) {
    const m = await import('@/logic/trials.fixture');
    if (id !== m.FIXTURE_TASK_ID) throw new ApiError(404, 'not_found', 'No such public task.');
    return m.fixtureDetail;
  }
  return api.trial(id);
}
