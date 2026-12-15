# Dbot desktop guide

## First launch

Launch **Dbot** from the application menu or run `dbot-gui`. The lower-left indicator turns green once the app connects. It uses the running engine if available and starts one if the socket has no listener. Open the indicator and press **엔진 시작** (Start engine) if startup needs to be retried.

![First launch: empty session list and connected PTY engine](img/first-launch.png)

## Create a session

On first launch use the form; otherwise click **새 세션** (New session). Enter a name and choose a working folder. For a Git folder, enable the worktree checkbox and enter a branch to use a linked worktree rather than editing the original folder directly. Add collaboration rules as notes and attach context files under **먼저 읽을 파일** (Files to read first). The lead and its workers receive this context.

Select a BOT agent (`omp`, `claude`, or `codex`), optionally choose a model, and set effort. Leave the model blank for the CLI default. Click **세션 만들기** (Create session). Use **세션 설정** to adjust settings later; model changes do not retarget existing named workers.

![Filled session form: folder, notes, context picker, lead, model and effort](img/session-form.png)

## Chat, missions, and workers

Type an outcome into chat. The lead can answer directly or start a mission; when it starts one, a mission card appears. Check the proposed slices before clicking **승인** (Approve) or **반려** (Reject) with a reason. Use **Retry** on an eligible failed/blocked task, **Cancel** to stop a mission, and the inline answer field when a task asks a question.

![Lead chat, plan approval card, and live mission graph](img/mission.png)

Click the mission card to show its graph; select a node to open the worker panel. Inspect output, prompt, or results (including any files the worker returned). **그래프 접기** (Collapse graph) gives chat more room.

![Worker panel showing the fake planner's terminal output](img/worker-panel.png)

## Attachments and usage

In chat or a running worker's inbox, use **파일 첨부** (Attach file), paste a clipboard image, or drag in files. Check the draft before sending. Chat attachments go to the lead; inbox attachments go to the selected worker. Attaching something to chat does not send it directly to a worker.

The **AI 사용량** meter is below the session list. Use its refresh control before heavy work or after switching providers. The app checks automatically every two minutes while visible; a provider with no available quota information need not have a meter reading.

## Fake mode and keyboard

Open the engine indicator and toggle **가짜 워커 모드 (테스트용)**. This restarts only an engine the app started; it cannot switch an engine owned by systemd or an external terminal. Use a disposable folder for fake work: the fake worker still writes files.

![Engine settings with fake-mode toggle](img/engine-settings.png)

| Key | Action |
| --- | --- |
| Enter | Send chat or submit an inline answer; composing text is not sent. |
| Shift+Enter | Insert a newline in chat. |
| Esc | Close the session sheet, worker panel, or open cancel confirmation. |
| Left/Right | Move between tabs while a worker-panel tab has focus. |

[Worked examples](examples.md) · [Install and troubleshooting](../README.md)
