| case | what | wandb-online | online | local | notes (modgrad) |
|---|---|---|---|---|---|
| 01_basic_loop | init(project,name,group,tags,notes,config=argparse) + log(step=,commit=False) + summary + finish | PASS | PASS | PASS |  |
| 02_context_manager | with wandb.init() as run: run.log(...) ; exception inside -> exit_code 1 | PASS | PASS | PASS |  |
| 03_resume_id | init(id=...), finish, then init(id=..., resume='allow') continues the step count; run.resumed | PASS | PASS | PASS |  |
| 04_config_access | wandb.config.x attribute access/assignment, update(), setdefaults, allow_val_change, as_dict | PASS | PASS | PASS |  |
| 05_define_metric | define_metric(step_metric=, summary='min'/'max', glob) and the summary it implies | PASS | PASS | PASS |  |
| 06_table | wandb.Table(columns, data) + add_data, logged; dataframe table | PASS | PASS | PASS |  |
| 07_image | wandb.Image(numpy HxWx3 uint8, caption=), a list of Images (Lightning's log_image), PIL image | PASS | PASS | PASS |  |
| 08_histogram | wandb.Histogram(np array), Histogram(np_histogram=), raw numpy array and torch tensor | PASS | PASS | PASS |  |
| 09_plot | wandb.plot.line / scatter / bar / histogram / line_series / confusion_matrix | PASS | PASS | PASS |  |
| 10_artifact | wandb.Artifact add_file/add_dir + log_artifact + use_artifact(...).download() | PASS | PASS | PASS |  |
| 11_watch_torch | wandb.watch(model, log='all', log_freq=1) on a tiny CPU torch model | PASS | PASS | PASS |  |
| 12_hf_trainer | HF Trainer(report_to='wandb') with a tiny from-config model (script swapped the import only) | PASS | PASS | PASS |  |
| 13_lightning | Lightning Trainer(logger=WandbLogger(project=...)) (script swapped the import only) | PASS | PASS | PASS |  |
| 14_api_read | wandb.Api().runs('<project>'), api.run(path), run.history(), run.summary, run.config | PASS | PASS | PASS |  |
| 15_env_vars | WANDB_PROJECT / WANDB_NAME / WANDB_RUN_GROUP / WANDB_TAGS / WANDB_NOTES / WANDB_JOB_TYPE / WANDB_RUN_ID / WANDB_ENTITY | PASS | PASS | PASS |  |
| 16_env_offline_dir_silent | WANDB_MODE=offline + WANDB_DIR=<dir> + WANDB_SILENT=true: written under WANDB_DIR, nothing printed | PASS | PASS | PASS |  |
| 17_disabled | WANDB_MODE=disabled: every call is a no-op, nothing raises, nothing stored | PASS | PASS | PASS |  |
| 18_sweep_agent | wandb.sweep(grid config) + wandb.agent(sweep_id, function=train, count=3); train reads wandb.config | PASS | PASS | PASS |  |
| 19_log_values | log(): nested dicts, numpy/torch scalars, None/NaN, strings, '_step' key, wandb.log(commit=False) then wandb.log() | PASS | PASS | PASS |  |
| 20_run_attrs | run attributes people read/write: name setter, tags/notes setters, start_time, resumed, settings, project_url, sweep_id, _label | PASS | PASS | PASS |  |
| 21_alert_save | wandb.alert(level=AlertLevel.WARN), wandb.save('*.ckpt', policy='end'), run.log_code() | PASS | PASS | PASS |  |
| 22_misc_api | wandb.require, wandb.Settings(...), wandb.login(key=), wandb.errors.*, wandb.sdk / wandb.wandb_run imports | PASS | PASS | PASS |  |
| 23_reinit_loop | several runs in one process: for seed in ...: wandb.init(reinit=True) ... run.finish() | PASS | PASS | PASS |  |
| 24_media_other | wandb.Html, wandb.Audio(np), wandb.Video(np), wandb.Object3D, wandb.Molecule/Plotly references | PASS | PASS | PASS |  |
| 25_summary_semantics | summary: last value of logged scalars, explicit override wins, nested dict update, numpy value | PASS | PASS | PASS |  |

- wandb-online: PASS 25
- online: PASS 25
- local: PASS 25

    01_basic_loop [online] PASS        config from argparse -- {'batch_size': 32, 'lr': 0.0003}
    01_basic_loop [online] PASS        steps 0..4 -- [0, 1, 2, 3, 4]
    01_basic_loop [online] PASS        commit=False merged into one step
    01_basic_loop [online] PASS        display name -- basic
    01_basic_loop [online] PASS        group/tags/notes/job_type
    01_basic_loop [online] PASS        summary set explicitly -- {'best_acc': 0.4, 'exit_code': 0, 'final_loss': 0.2, 'train/acc': 0.4, 'train/loss': 0.2}
    01_basic_loop [online] PASS        finished
    01_basic_loop [local] PASS        config from argparse -- {'batch_size': 32, 'lr': 0.0003}
    01_basic_loop [local] PASS        steps 0..4 -- [0, 1, 2, 3, 4]
    01_basic_loop [local] PASS        commit=False merged into one step
    01_basic_loop [local] PASS        display name -- basic
    01_basic_loop [local] PASS        group/tags/notes/job_type
    01_basic_loop [local] PASS        summary set explicitly -- {'best_acc': 0.4, 'exit_code': 0, 'final_loss': 0.2, 'train/acc': 0.4, 'train/loss': 0.2}
    01_basic_loop [local] PASS        finished
    01_basic_loop [wandb-online] PASS        config from argparse -- {'batch_size': 32, 'lr': 0.0003}
    01_basic_loop [wandb-online] PASS        steps 0..4 -- [0, 1, 2, 3, 4]
    01_basic_loop [wandb-online] PASS        commit=False merged into one step
    01_basic_loop [wandb-online] PASS        display name -- basic
    01_basic_loop [wandb-online] PASS        group/tags/notes/job_type
    01_basic_loop [wandb-online] PASS        summary set explicitly -- {'best_acc': 0.4, 'exit_code': 0, 'final_loss': 0.2, 'train/acc': 0.4, 'train/loss': 0.2}
    01_basic_loop [wandb-online] PASS        finished
    01_basic_loop [wandb-online] PASS        traffic stayed local
    02_context_manager [online] PASS        run stored + finished
    02_context_manager [online] PASS        exception -> exit_code 1 -- {'exit_code': 1, 'x': 1.0}
    02_context_manager [local] PASS        run stored + finished
    02_context_manager [local] PASS        exception -> exit_code 1 -- {'exit_code': 1, 'x': 1.0}
    02_context_manager [wandb-online] PASS        run stored + finished
    02_context_manager [wandb-online] PASS        exception -> exit_code 1 -- {'exit_code': 1, 'x': 1}
    02_context_manager [wandb-online] PASS        traffic stayed local
    03_resume_id [online] PASS        one run for the id
    03_resume_id [online] PASS        steps continue 0..4 -- [0, 1, 2, 3, 4]
    03_resume_id [online] PASS        config kept -- {'lr': 1}
    03_resume_id [local] PASS        one run for the id
    03_resume_id [local] PASS        steps continue 0..4 -- [0, 1, 2, 3, 4]
    03_resume_id [local] PASS        config kept -- {'lr': 1}
    03_resume_id [wandb-online] PASS        one run for the id
    03_resume_id [wandb-online] PASS        steps continue 0..4 -- [0, 1, 2, 3, 4]
    03_resume_id [wandb-online] PASS        config kept -- {'lr': 1}
    03_resume_id [wandb-online] PASS        traffic stayed local
    04_config_access [online] PASS        config stored -- {'epochs': 3, 'lr': 0.2, 'model': {'depth': 2}, 'seed': 0, 'warmup': 10}
    04_config_access [local] PASS        config stored -- {'epochs': 3, 'lr': 0.2, 'model': {'depth': 2}, 'seed': 0, 'warmup': 10}
    04_config_access [wandb-online] PASS        config stored -- {'epochs': 3, 'lr': 0.2, 'model': {'depth': 2}, 'seed': 0, 'warmup': 10}
    04_config_access [wandb-online] PASS        traffic stayed local
    05_define_metric [online] PASS        summary='min' -- {'val/acc': {'max': 0.8}, 'val/loss': {'min': 0.3}}
    05_define_metric [online] PASS        summary='max'
    05_define_metric [online] PASS        step_metric recorded -- nowhere in config/meta/events
    05_define_metric [local] PASS        summary='min' -- {'val/acc': {'max': 0.8}, 'val/loss': {'min': 0.3}}
    05_define_metric [local] PASS        summary='max'
    05_define_metric [local] PASS        step_metric recorded -- nowhere in config/meta/events
    05_define_metric [wandb-online] PASS        summary='min' -- {'val/acc': {'max': 0.8}, 'val/loss': {'min': 0.3}}
    05_define_metric [wandb-online] PASS        summary='max'
    05_define_metric [wandb-online] PASS        step_metric recorded -- nowhere in config/meta/events
    05_define_metric [wandb-online] PASS        traffic stayed local
    06_table [online] PASS        table stored -- ['table samples {"columns": ["prompt", "completion", "score"], "data": [["2+2", "4", 1.0], ["3+3", "
    06_table [online] PASS        dataframe table stored
    06_table [local] PASS        table stored -- ['table samples {"columns": ["prompt", "completion", "score"], "data": [["2+2", "4", 1.0], ["3+3", "
    06_table [local] PASS        dataframe table stored
    06_table [wandb-online] PASS        table stored -- ['artifact log compat/run-40kjmifz-samples:v0 type=run_table digest=212b4b837d1e files=artifacts/run
    06_table [wandb-online] PASS        dataframe table stored
    06_table [wandb-online] PASS        traffic stayed local
    07_image [online] PASS        numpy image stored -- ['batch', 'pil', 'sample']
    07_image [online] PASS        list of images stored
    07_image [online] PASS        PIL image stored
    07_image [local] PASS        numpy image stored -- ['batch', 'pil', 'sample']
    07_image [local] PASS        list of images stored
    07_image [local] PASS        PIL image stored
    07_image [wandb-online] PASS        numpy image stored -- ['batch', 'pil', 'sample']
    07_image [wandb-online] PASS        list of images stored
    07_image [wandb-online] PASS        PIL image stored
    07_image [wandb-online] PASS        traffic stayed local
    08_histogram [online] PASS        Histogram -- {'raw': 'histogram', 'w': 'histogram', 'w_np': 'histogram'}
    08_histogram [online] PASS        np_histogram
    08_histogram [online] PASS        raw array -> histogram
    08_histogram [local] PASS        Histogram -- {'w': 'histogram', 'w_np': 'histogram', 'raw': 'histogram'}
    08_histogram [local] PASS        np_histogram
    08_histogram [local] PASS        raw array -> histogram
    08_histogram [wandb-online] PASS        Histogram -- {'raw': 'histogram', 'w': 'histogram', 'w_np': 'histogram'}
    08_histogram [wandb-online] PASS        np_histogram
    08_histogram [wandb-online] PASS        raw array -> histogram
    08_histogram [wandb-online] PASS        traffic stayed local
    09_plot [online] PASS        line
    09_plot [online] PASS        scatter
    09_plot [online] PASS        bar
    09_plot [online] PASS        hist
    09_plot [online] PASS        series
    09_plot [online] PASS        cm
    09_plot [local] PASS        line
    09_plot [local] PASS        scatter
    09_plot [local] PASS        bar
    09_plot [local] PASS        hist
    09_plot [local] PASS        series
    09_plot [local] PASS        cm
    09_plot [wandb-online] PASS        line
    09_plot [wandb-online] PASS        scatter
    09_plot [wandb-online] PASS        bar
    09_plot [wandb-online] PASS        hist
    09_plot [wandb-online] PASS        series
    09_plot [wandb-online] PASS        cm
    09_plot [wandb-online] PASS        traffic stayed local
    10_artifact [online] PASS        artifact recorded on producer
    10_artifact [online] PASS        file content stored with the obs data -- not under the obs root; client-side copies: ['artifacts/compat/my-model/v0/files/model.pt']
    10_artifact [online] PASS        use_artifact recorded on consumer
    10_artifact [local] PASS        artifact recorded on producer
    10_artifact [local] PASS        file content stored with the obs data -- not under the obs root; client-side copies: []
    10_artifact [local] PASS        use_artifact recorded on consumer
    10_artifact [wandb-online] PASS        artifact recorded on producer
    10_artifact [wandb-online] PASS        file content stored with the obs data -- not under the obs root; client-side copies: []
    10_artifact [wandb-online] PASS        use_artifact recorded on consumer
    10_artifact [wandb-online] PASS        traffic stayed local
    11_watch_torch [online] PASS        gradient stats -- ['grad_norm/total', 'layers/0/grad_norm', 'layers/0/param_norm', 'layers/1/grad_norm', 'layers/1/param_norm', 'loss', 'p
    11_watch_torch [online] PASS        parameter stats (log='all')
    11_watch_torch [local] PASS        gradient stats -- ['grad_norm/total', 'layers/0/grad_norm', 'layers/0/param_norm', 'layers/1/grad_norm', 'layers/1/param_norm', 'loss', 'p
    11_watch_torch [local] PASS        parameter stats (log='all')
    11_watch_torch [wandb-online] PASS        gradient stats -- ['gradients/0.bias', 'gradients/0.weight', 'gradients/2.bias', 'gradients/2.weight', 'loss', 'parameters/0.bias', 'param
    11_watch_torch [wandb-online] PASS        parameter stats (log='all')
    11_watch_torch [wandb-online] PASS        traffic stayed local
    12_hf_trainer [online] PASS        train/loss logged to obs -- ['train/epoch', 'train/global_step', 'train/grad_norm', 'train/learning_rate', 'train/loss']
    12_hf_trainer [online] PASS        TrainingArguments in config
    12_hf_trainer [local] PASS        train/loss logged to obs -- ['train/epoch', 'train/global_step', 'train/grad_norm', 'train/learning_rate', 'train/loss']
    12_hf_trainer [local] PASS        TrainingArguments in config
    12_hf_trainer [wandb-online] PASS        train/loss logged to obs -- ['train/epoch', 'train/global_step', 'train/grad_norm', 'train/learning_rate', 'train/loss']
    12_hf_trainer [wandb-online] PASS        TrainingArguments in config
    12_hf_trainer [wandb-online] PASS        traffic stayed local
    13_lightning [online] PASS        train_loss logged to obs -- ['epoch', 'train_loss', 'trainer/global_step']
    13_lightning [online] PASS        hparams in config
    13_lightning [local] PASS        train_loss logged to obs -- ['epoch', 'train_loss', 'trainer/global_step']
    13_lightning [local] PASS        hparams in config
    13_lightning [wandb-online] PASS        train_loss logged to obs -- ['epoch', 'train_loss', 'trainer/global_step']
    13_lightning [wandb-online] PASS        hparams in config
    13_lightning [wandb-online] PASS        traffic stayed local
    14_api_read [online] PASS        Api read side works
    14_api_read [local] PASS        Api read side works
    14_api_read [wandb-online] PASS        Api read side works
    14_api_read [wandb-online] PASS        traffic stayed local
    15_env_vars [online] PASS        project + run id -- ['compat/artifact-consumer-4034', 'compat/artifact-producer-eb73', 'compat/basic-c896', 'compat/cfg-0f93', 'compat/ctx-err-0793', 'compat/ctx-ok-ffce', 'compat/defmetric-1d7d', 'compat/hf-trainer-a3b1', 'compat/hist-b6d0', 'compat/image-1c2d', 'compat/lightning-ed78', 'compat/plot-de32', 'compat/resume-me', 'compat/table-48a8', 'compat/watch-4b6d', 'compat-api/api-src-3e53', 'compat-env/envid123']
    15_env_vars [online] PASS        name/group/tags/notes/job_type -- {'argv': ['/steam/rotko/modgrad-obs/clients/python/tests/wandb_compat/run.py', '--child', '/steam/rotko/modgrad-obs/clients/python/tests/wandb_compat/
    15_env_vars [online] PASS        entity
    15_env_vars [local] PASS        project + run id -- ['compat/artifact-consumer', 'compat/artifact-producer', 'compat/basic', 'compat/cfg', 'compat/ctx-err', 'compat/ctx-ok', 'compat/defmetric', 'compat/hf-trainer', 'compat/hist', 'compat/image', 'compat/lightning', 'compat/plot', 'compat/resume-me', 'compat/table', 'compat/watch', 'compat-api/api-src', 'compat-env/envid123']
    15_env_vars [local] PASS        name/group/tags/notes/job_type -- {'argv': ['/steam/rotko/modgrad-obs/clients/python/tests/wandb_compat/run.py', '--child', '/steam/rotko/modgrad-obs/clients/python/tests/wandb_compat/
    15_env_vars [local] PASS        entity
    15_env_vars [wandb-online] PASS        project + run id -- ['compat/40kjmifz', 'compat/5o1fghnz', 'compat/7cyiifz6', 'compat/8w8xk3r6', 'compat/98n8wkzn', 'compat/a4rzfw29', 'compat/bdfk9ll1', 'compat/blffgyry', 'compat/d9li2b6j', 'compat/ev4u93eq', 'compat/iiq3uhby', 'compat/po5g54xv', 'compat/pw0m78gj', 'compat/resume-me', 'compat/sajr2351', 'compat-api/skzaz41o', 'compat-env/envid123']
    15_env_vars [wandb-online] PASS        name/group/tags/notes/job_type -- {'display_name': 'env-run', 'entity': 'my-team', 'group': 'g-env', 'job_type': 'eval', 'notes': 'from env', 'program': '/steam/rotko/modgrad-obs/clien
    15_env_vars [wandb-online] PASS        entity
    15_env_vars [wandb-online] PASS        traffic stayed local
    16_env_offline_dir_silent [online] PASS        run under WANDB_DIR -- found: ['wandb-dir/obs/runs/compat/offline-dir']
    16_env_offline_dir_silent [online] PASS        WANDB_SILENT: no stderr
    16_env_offline_dir_silent [local] PASS        run under WANDB_DIR -- found: ['wandb-dir/obs/runs/compat/offline-dir']
    16_env_offline_dir_silent [local] PASS        WANDB_SILENT: no stderr
    16_env_offline_dir_silent [wandb-online] PASS        run under WANDB_DIR -- found: []
    16_env_offline_dir_silent [wandb-online] PASS        WANDB_SILENT: no stderr
    16_env_offline_dir_silent [wandb-online] PASS        traffic stayed local
    17_disabled [online] PASS        nothing stored
    17_disabled [local] PASS        nothing stored
    17_disabled [wandb-online] PASS        nothing stored
    17_disabled [wandb-online] PASS        traffic stayed local
    18_sweep_agent [online] PASS        3 runs with the grid's lr values -- [0.001, 0.01, 0.1]
    18_sweep_agent [online] PASS        runs share the sweep id
    18_sweep_agent [local] PASS        3 runs with the grid's lr values -- [0.001, 0.01, 0.1]
    18_sweep_agent [local] PASS        runs share the sweep id
    18_sweep_agent [wandb-online] PASS        3 runs with the grid's lr values -- [0.001, 0.01, 0.1]
    18_sweep_agent [wandb-online] PASS        runs share the sweep id
    18_sweep_agent [wandb-online] PASS        traffic stayed local
    19_log_values [online] PASS        nested + numpy scalars -- {'flag': 1.0, 'n': 7.0, 'train/loss': 0.5, 'train/lr': 0.001}
    19_log_values [online] PASS        commit=False merges with the next log -- {'partial': 1.0, 'rest': 2.0}
    19_log_values [online] PASS        string -> event
    19_log_values [online] PASS        explicit step then implicit -- [0, 1, 2, 10]
    19_log_values [local] PASS        nested + numpy scalars -- {'flag': 1.0, 'n': 7.0, 'train/loss': 0.5, 'train/lr': 0.001}
    19_log_values [local] PASS        commit=False merges with the next log -- {'partial': 1.0, 'rest': 2.0}
    19_log_values [local] PASS        string -> event
    19_log_values [local] PASS        explicit step then implicit -- [0, 1, 2, 10]
    19_log_values [wandb-online] PASS        nested + numpy scalars -- {'flag': 1.0, 'n': 7.0, 'train/loss': 0.5, 'train/lr': 0.001}
    19_log_values [wandb-online] PASS        commit=False merges with the next log -- {'partial': 1.0, 'rest': 2.0}
    19_log_values [wandb-online] PASS        string -> event
    19_log_values [wandb-online] PASS        explicit step then implicit -- [0, 1, 2, 10]
    19_log_values [wandb-online] PASS        traffic stayed local
    20_run_attrs [online] PASS        renamed display name stored -- attrs-renamed
    20_run_attrs [online] PASS        tags/notes setters stored -- (['a', 'b'], 'set later')
    20_run_attrs [local] PASS        renamed display name stored -- attrs-renamed
    20_run_attrs [local] PASS        tags/notes setters stored -- (['a', 'b'], 'set later')
    20_run_attrs [wandb-online] PASS        renamed display name stored -- attrs-renamed
    20_run_attrs [wandb-online] PASS        tags/notes setters stored -- (['a', 'b'], 'set later')
    20_run_attrs [wandb-online] PASS        traffic stayed local
    21_alert_save [online] PASS        alert event
    21_alert_save [online] PASS        saved file stored -- ['arrays.jsonl', 'config.json', 'events.jsonl', 'files/best.ckpt', 'metrics.jsonl', 'summary.json']
    21_alert_save [local] PASS        alert event
    21_alert_save [local] PASS        saved file stored -- ['arrays.jsonl', 'config.json', 'events.jsonl', 'files/best.ckpt', 'metrics.jsonl', 'summary.json']
    21_alert_save [wandb-online] PASS        alert event
    21_alert_save [wandb-online] PASS        saved file stored -- ['arrays.jsonl', 'config.json', 'events.jsonl', 'files/best.ckpt', 'files/config.yaml', 'files/requirements.txt', 'files/wandb-metadata.json', 'files/wandb-summary.json', 'metrics.jsonl', 'summary.json']
    21_alert_save [wandb-online] PASS        traffic stayed local
    22_misc_api [online] PASS        run stored
    22_misc_api [local] PASS        run stored
    22_misc_api [wandb-online] PASS        run stored
    22_misc_api [wandb-online] PASS        traffic stayed local
    23_reinit_loop [online] PASS        3 runs -- [0, 1, 2]
    23_reinit_loop [local] PASS        3 runs -- [0, 1, 2]
    23_reinit_loop [wandb-online] PASS        3 runs -- [0, 1, 2]
    23_reinit_loop [wandb-online] PASS        traffic stayed local
    24_media_other [online] PASS        html
    24_media_other [online] PASS        audio
    24_media_other [online] PASS        video
    24_media_other [local] PASS        html
    24_media_other [local] PASS        audio
    24_media_other [local] PASS        video
    24_media_other [wandb-online] PASS        html
    24_media_other [wandb-online] PASS        audio
    24_media_other [wandb-online] PASS        video
    24_media_other [wandb-online] PASS        traffic stayed local
    25_summary_semantics [online] PASS        explicit override wins -- {'eval': {'acc': 0.75}, 'exit_code': 0, 'loss': 0.01, 'step_i': 2.0}
    25_summary_semantics [online] PASS        int scalars get a summary
    25_summary_semantics [online] PASS        nested + numpy
    25_summary_semantics [local] PASS        explicit override wins -- {'eval': {'acc': 0.75}, 'exit_code': 0, 'loss': 0.01, 'step_i': 2.0}
    25_summary_semantics [local] PASS        int scalars get a summary
    25_summary_semantics [local] PASS        nested + numpy
    25_summary_semantics [wandb-online] PASS        explicit override wins -- {'eval': {'acc': 0.75}, 'exit_code': 0, 'loss': 0.01, 'step_i': 2}
    25_summary_semantics [wandb-online] PASS        int scalars get a summary
    25_summary_semantics [wandb-online] PASS        nested + numpy
    25_summary_semantics [wandb-online] PASS        traffic stayed local

Notes (2026-10-30, wandb 0.31.0, `run.py --modes wandb-online,online,local`):

- Run inside a network namespace with loopback only (`unshare -rn`, `ip link set lo up`):
  no route off the machine, and every case's "traffic stayed local" check (no `wandb.ai`
  in any SDK log) passed.
- 22_misc_api now calls `wandb.login(key=os.environ.get("WANDB_API_KEY") or "x" * 40)`:
  people log in with their real key, so the case tests the API rather than the
  server's refusal of a made-up key (which is correct: 401). Where nothing checks the
  key (online/local modes) the made-up key is still used.
- Served by the door: `wandb.Api()` runs (filters, order, pages), run, history,
  scan_history (wandb-core's RunParquetHistory with no parquet files, all rows as live
  data, then SampledHistoryPage / HistoryPage), summary, config, files; artifact
  use / download; sweeps (grid, random; bayes runs as random search, early_terminate
  is not applied).
