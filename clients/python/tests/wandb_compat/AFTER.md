| case | what | online | local | wandb | notes (modgrad) |
|---|---|---|---|---|---|
| 01_basic_loop | init(project,name,group,tags,notes,config=argparse) + log(step=,commit=False) + summary + finish | PASS | PASS | PASS |  |
| 02_context_manager | with wandb.init() as run: run.log(...) ; exception inside -> exit_code 1 | PASS | PASS | PASS |  |
| 03_resume_id | init(id=...), finish, then init(id=..., resume='allow') continues the step count; run.resumed | PASS | PASS | SKIP |  |
| 04_config_access | wandb.config.x attribute access/assignment, update(), setdefaults, allow_val_change, as_dict | PASS | PASS | PASS |  |
| 05_define_metric | define_metric(step_metric=, summary='min'/'max', glob) and the summary it implies | PASS | PASS | PASS |  |
| 06_table | wandb.Table(columns, data) + add_data, logged; dataframe table | PASS | PASS | PASS |  |
| 07_image | wandb.Image(numpy HxWx3 uint8, caption=), a list of Images (Lightning's log_image), PIL image | PASS | PASS | PASS |  |
| 08_histogram | wandb.Histogram(np array), Histogram(np_histogram=), raw numpy array and torch tensor | PASS | PASS | PASS |  |
| 09_plot | wandb.plot.line / scatter / bar / histogram / line_series / confusion_matrix | PASS | PASS | PASS |  |
| 10_artifact | wandb.Artifact add_file/add_dir + log_artifact + use_artifact(...).download() | SILENT-DROP | PASS | SKIP | file content stored with the obs data: not under the obs root; client-side copies: ['artifacts/compat/my-model/v0/files/model.pt'] |
| 11_watch_torch | wandb.watch(model, log='all', log_freq=1) on a tiny CPU torch model | PASS | PASS | PASS |  |
| 12_hf_trainer | HF Trainer(report_to='wandb') with a tiny from-config model (script swapped the import only) | PASS | PASS | PASS |  |
| 13_lightning | Lightning Trainer(logger=WandbLogger(project=...)) (script swapped the import only) | PASS | PASS | PASS |  |
| 14_api_read | wandb.Api().runs('<project>'), api.run(path), run.history(), run.summary, run.config | PASS | PASS | SKIP |  |
| 15_env_vars | WANDB_PROJECT / WANDB_NAME / WANDB_RUN_GROUP / WANDB_TAGS / WANDB_NOTES / WANDB_JOB_TYPE / WANDB_RUN_ID / WANDB_ENTITY | PASS | PASS | PASS |  |
| 16_env_offline_dir_silent | WANDB_MODE=offline + WANDB_DIR=<dir> + WANDB_SILENT=true: written under WANDB_DIR, nothing printed | PASS | PASS | PASS |  |
| 17_disabled | WANDB_MODE=disabled: every call is a no-op, nothing raises, nothing stored | PASS | PASS | PASS |  |
| 18_sweep_agent | wandb.sweep(grid config) + wandb.agent(sweep_id, function=train, count=3); train reads wandb.config | PASS | PASS | SKIP |  |
| 19_log_values | log(): nested dicts, numpy/torch scalars, None/NaN, strings, '_step' key, wandb.log(commit=False) then wandb.log() | PASS | PASS | PASS |  |
| 20_run_attrs | run attributes people read/write: name setter, tags/notes setters, start_time, resumed, settings, project_url, sweep_id, _label | PASS | PASS | PASS |  |
| 21_alert_save | wandb.alert(level=AlertLevel.WARN), wandb.save('*.ckpt', policy='end'), run.log_code() | SILENT-DROP | PASS | PASS | saved file stored: ['arrays.jsonl', 'config.json', 'events.jsonl', 'metrics.jsonl', 'summary.json'] |
| 22_misc_api | wandb.require, wandb.Settings(...), wandb.login(key=), wandb.errors.*, wandb.sdk / wandb.wandb_run imports | PASS | PASS | PASS |  |
| 23_reinit_loop | several runs in one process: for seed in ...: wandb.init(reinit=True) ... run.finish() | PASS | PASS | PASS |  |
| 24_media_other | wandb.Html, wandb.Audio(np), wandb.Video(np), wandb.Object3D, wandb.Molecule/Plotly references | PASS | PASS | PASS |  |
| 25_summary_semantics | summary: last value of logged scalars, explicit override wins, nested dict update, numpy value | PASS | PASS | PASS |  |

- online: PASS 23, SILENT-DROP 2
- local: PASS 25
- wandb: PASS 21, SKIP 4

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
    02_context_manager [online] PASS        run stored + finished
    02_context_manager [online] PASS        exception -> exit_code 1 -- {'exit_code': 1, 'x': 1.0}
    02_context_manager [local] PASS        run stored + finished
    02_context_manager [local] PASS        exception -> exit_code 1 -- {'exit_code': 1, 'x': 1.0}
    03_resume_id [online] PASS        one run for the id
    03_resume_id [online] PASS        steps continue 0..4 -- [0, 1, 2, 3, 4]
    03_resume_id [online] PASS        config kept -- {'lr': 1}
    03_resume_id [local] PASS        one run for the id
    03_resume_id [local] PASS        steps continue 0..4 -- [0, 1, 2, 3, 4]
    03_resume_id [local] PASS        config kept -- {'lr': 1}
    04_config_access [online] PASS        config stored -- {'epochs': 3, 'lr': 0.2, 'model': {'depth': 2}, 'seed': 0, 'warmup': 10}
    04_config_access [local] PASS        config stored -- {'epochs': 3, 'lr': 0.2, 'model': {'depth': 2}, 'seed': 0, 'warmup': 10}
    05_define_metric [online] PASS        summary='min' -- {'val/acc': {'max': 0.8}, 'val/loss': {'min': 0.3}}
    05_define_metric [online] PASS        summary='max'
    05_define_metric [online] PASS        step_metric recorded -- nowhere in config/meta/events
    05_define_metric [local] PASS        summary='min' -- {'val/acc': {'max': 0.8}, 'val/loss': {'min': 0.3}}
    05_define_metric [local] PASS        summary='max'
    05_define_metric [local] PASS        step_metric recorded -- nowhere in config/meta/events
    06_table [online] PASS        table stored -- ['table samples {"columns": ["prompt", "completion", "score"], "data": [["2+2", "4", 1.0], ["3+3", "
    06_table [online] PASS        dataframe table stored
    06_table [local] PASS        table stored -- ['table samples {"columns": ["prompt", "completion", "score"], "data": [["2+2", "4", 1.0], ["3+3", "
    06_table [local] PASS        dataframe table stored
    07_image [online] PASS        numpy image stored -- ['batch', 'pil', 'sample']
    07_image [online] PASS        list of images stored
    07_image [online] PASS        PIL image stored
    07_image [local] PASS        numpy image stored -- ['batch', 'pil', 'sample']
    07_image [local] PASS        list of images stored
    07_image [local] PASS        PIL image stored
    08_histogram [online] PASS        Histogram -- {'raw': 'histogram', 'w': 'histogram', 'w_np': 'histogram'}
    08_histogram [online] PASS        np_histogram
    08_histogram [online] PASS        raw array -> histogram
    08_histogram [local] PASS        Histogram -- {'w': 'histogram', 'w_np': 'histogram', 'raw': 'histogram'}
    08_histogram [local] PASS        np_histogram
    08_histogram [local] PASS        raw array -> histogram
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
    10_artifact [online] PASS        artifact recorded on producer
    10_artifact [online] SILENT-DROP file content stored with the obs data -- not under the obs root; client-side copies: ['artifacts/compat/my-model/v0/files/model.pt']
    10_artifact [online] PASS        use_artifact recorded on consumer
    10_artifact [local] PASS        artifact recorded on producer
    10_artifact [local] PASS        file content stored with the obs data -- not under the obs root; client-side copies: []
    10_artifact [local] PASS        use_artifact recorded on consumer
    11_watch_torch [online] PASS        gradient stats -- ['grad_norm/total', 'layers/0/grad_norm', 'layers/0/param_norm', 'layers/1/grad_norm', 'layers/1/param_norm', 'loss', 'p
    11_watch_torch [online] PASS        parameter stats (log='all')
    11_watch_torch [local] PASS        gradient stats -- ['grad_norm/total', 'layers/0/grad_norm', 'layers/0/param_norm', 'layers/1/grad_norm', 'layers/1/param_norm', 'loss', 'p
    11_watch_torch [local] PASS        parameter stats (log='all')
    12_hf_trainer [online] PASS        train/loss logged to obs -- ['train/epoch', 'train/global_step', 'train/grad_norm', 'train/learning_rate', 'train/loss']
    12_hf_trainer [online] PASS        TrainingArguments in config
    12_hf_trainer [local] PASS        train/loss logged to obs -- ['train/epoch', 'train/global_step', 'train/grad_norm', 'train/learning_rate', 'train/loss']
    12_hf_trainer [local] PASS        TrainingArguments in config
    13_lightning [online] PASS        train_loss logged to obs -- ['epoch', 'train_loss', 'trainer/global_step']
    13_lightning [online] PASS        hparams in config
    13_lightning [local] PASS        train_loss logged to obs -- ['epoch', 'train_loss', 'trainer/global_step']
    13_lightning [local] PASS        hparams in config
    14_api_read [online] PASS        Api read side works
    14_api_read [local] PASS        Api read side works
    15_env_vars [online] PASS        project + run id -- ['compat/artifact-consumer-a230', 'compat/artifact-producer-cce1', 'compat/basic-7113', 'compat/cfg-1fed', 'compat/ctx-err-10d7', 'compat/ctx-ok-4ec1', 'compat/defmetric-6dd7', 'compat/hf-trainer-a3b1', 'compat/hist-5d01', 'compat/image-2c61', 'compat/lightning-e37e', 'compat/plot-d06b', 'compat/resume-me', 'compat/table-3299', 'compat/watch-9290', 'compat-api/api-src-2139', 'compat-env/envid123']
    15_env_vars [online] PASS        name/group/tags/notes/job_type -- {'argv': ['/steam/rotko/modgrad-obs/clients/python/tests/wandb_compat/run.py', '--child', '/steam/rotko/modgrad-obs/clients/python/tests/wandb_compat/
    15_env_vars [online] PASS        entity
    15_env_vars [local] PASS        project + run id -- ['compat/artifact-consumer', 'compat/artifact-producer', 'compat/basic', 'compat/cfg', 'compat/ctx-err', 'compat/ctx-ok', 'compat/defmetric', 'compat/hf-trainer', 'compat/hist', 'compat/image', 'compat/lightning', 'compat/plot', 'compat/resume-me', 'compat/table', 'compat/watch', 'compat-api/api-src', 'compat-env/envid123']
    15_env_vars [local] PASS        name/group/tags/notes/job_type -- {'argv': ['/steam/rotko/modgrad-obs/clients/python/tests/wandb_compat/run.py', '--child', '/steam/rotko/modgrad-obs/clients/python/tests/wandb_compat/
    15_env_vars [local] PASS        entity
    16_env_offline_dir_silent [online] PASS        run under WANDB_DIR -- found: ['wandb-dir/obs/runs/compat/offline-dir']
    16_env_offline_dir_silent [online] PASS        WANDB_SILENT: no stderr
    16_env_offline_dir_silent [local] PASS        run under WANDB_DIR -- found: ['wandb-dir/obs/runs/compat/offline-dir']
    16_env_offline_dir_silent [local] PASS        WANDB_SILENT: no stderr
    17_disabled [online] PASS        nothing stored
    17_disabled [local] PASS        nothing stored
    18_sweep_agent [online] PASS        3 runs with the grid's lr values -- [0.001, 0.01, 0.1]
    18_sweep_agent [online] PASS        runs share the sweep id
    18_sweep_agent [local] PASS        3 runs with the grid's lr values -- [0.001, 0.01, 0.1]
    18_sweep_agent [local] PASS        runs share the sweep id
    19_log_values [online] PASS        nested + numpy scalars -- {'flag': 1.0, 'n': 7.0, 'train/loss': 0.5, 'train/lr': 0.001}
    19_log_values [online] PASS        commit=False merges with the next log -- {'partial': 1.0, 'rest': 2.0}
    19_log_values [online] PASS        string -> event
    19_log_values [online] PASS        explicit step then implicit -- [0, 1, 2, 10]
    19_log_values [local] PASS        nested + numpy scalars -- {'flag': 1.0, 'n': 7.0, 'train/loss': 0.5, 'train/lr': 0.001}
    19_log_values [local] PASS        commit=False merges with the next log -- {'partial': 1.0, 'rest': 2.0}
    19_log_values [local] PASS        string -> event
    19_log_values [local] PASS        explicit step then implicit -- [0, 1, 2, 10]
    20_run_attrs [online] PASS        renamed display name stored -- attrs-renamed
    20_run_attrs [online] PASS        tags/notes setters stored -- (['a', 'b'], 'set later')
    20_run_attrs [local] PASS        renamed display name stored -- attrs-renamed
    20_run_attrs [local] PASS        tags/notes setters stored -- (['a', 'b'], 'set later')
    21_alert_save [online] PASS        alert event
    21_alert_save [online] SILENT-DROP saved file stored -- ['arrays.jsonl', 'config.json', 'events.jsonl', 'metrics.jsonl', 'summary.json']
    21_alert_save [local] PASS        alert event
    21_alert_save [local] PASS        saved file stored -- ['arrays.jsonl', 'config.json', 'events.jsonl', 'files/best.ckpt', 'metrics.jsonl', 'summary.json']
    22_misc_api [online] PASS        run stored
    22_misc_api [local] PASS        run stored
    23_reinit_loop [online] PASS        3 runs -- [0, 1, 2]
    23_reinit_loop [local] PASS        3 runs -- [0, 1, 2]
    24_media_other [online] PASS        html
    24_media_other [online] PASS        audio
    24_media_other [online] PASS        video
    24_media_other [local] PASS        html
    24_media_other [local] PASS        audio
    24_media_other [local] PASS        video
    25_summary_semantics [online] PASS        explicit override wins -- {'eval': {'acc': 0.75}, 'exit_code': 0, 'loss': 0.01, 'step_i': 2.0}
    25_summary_semantics [online] PASS        int scalars get a summary
    25_summary_semantics [online] PASS        nested + numpy
    25_summary_semantics [local] PASS        explicit override wins -- {'eval': {'acc': 0.75}, 'exit_code': 0, 'loss': 0.01, 'step_i': 2.0}
    25_summary_semantics [local] PASS        int scalars get a summary
    25_summary_semantics [local] PASS        nested + numpy
