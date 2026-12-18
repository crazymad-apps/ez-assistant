// 可控模型依据真实工具回执和附件路径推进采购流程。
type Message = Readonly<{ role?: string; tool_call_id?: string; content?: unknown }>;
type Call = { name: string; args: object; step: string };

function messageText(message?: Message): string {
  const content = message?.content;
  if (typeof content === 'string') return content;
  return Array.isArray(content) ? content.map(part => part.text ?? '').join('\n') : '';
}

function call(step: string, name: string, args: object): Call {
  return { step, name, args };
}

export function purchaseFixture(messages: readonly Message[]): Call | string | undefined {
  const last = messages.at(-1);
  const user = messageText(messages.findLast(message => message.role === 'user'));
  const step = last?.tool_call_id?.split('--')[0];

  if (user.includes('F02_IM_PARTS')) {
    if (user.includes('Internal message from a colleague')) {
      const line = user.split('\n').find(value => value.startsWith('{') && value.includes('"message_kind"'));
      if (!line) throw new Error('图片复核未收到交接信封');
      const peer = JSON.parse(line);
      const path = peer.files[0].readable_path;
      if (peer.message_kind === 'request' && !step) return call('return-image', 'send_to_assistant', {
        assistant_id: peer.from_assistant_id, reply_to: peer.message_id, message: 'F02_IM_PARTS 已复核', files: [path],
      });
      if (peer.message_kind === 'reply') {
        if (!step) return call('image', 'publish_message', { parts: [{ type: 'image', path }] });
        if (step === 'image') return call('file', 'publish_message', { parts: [{ type: 'file', path }] });
        if (step === 'file') return call('mixed', 'publish_message', { parts: [
          { type: 'text', text: '本周趋势' }, { type: 'image', path },
          { type: 'text', text: '明细见原文件' }, { type: 'file', path },
        ] });
      }
    } else {
      if (!step) return call('find-reviewer', 'list_assistants', {});
      if (step === 'find-reviewer') {
        const peers = JSON.parse(messageText(last)) as {name: string; assistant_id: string}[];
        const reviewer = peers.find(peer => peer.name === '图片复核员');
        const path = user.match(/图片 趋势.png：([^\n]+)/)?.[1]?.trim();
        if (!reviewer || !path) throw new Error('图片复核缺少接收方或原图');
        return call('send-image', 'send_to_assistant', { assistant_id: reviewer.assistant_id,
          message: 'F02_IM_PARTS 请复核原图', files: [path] });
      }
    }
    return 'NO_REPLY';
  }
  // v0.37.2 F04：新建工作区，在其中派一项任务。
  if (messages.some(message => messageText(message).includes('F04_PROJECT'))) {
    const text = messageText(last);
    if (step === 'project') return call('project-work', 'create_work_session', { title: 'F04 大纲', workspace_id: text.match(/w_[\w-]+/)?.[0] });
    if (step === 'project-work') return call('project-send', 'send_to_work_session', { session_id: text.match(/work_cd_[\w-]+/)?.[0], message: 'F04_PROJECT 写大纲' });
    if (step === 'outline') return call('outline-report', 'report_to_controller', { message: '大纲完成', files: [] });
    if (step === 'outline-report') return call('goal', 'update_goal', { status: 'complete', summary: '大纲完成' });
    if (!step && user.includes('F04_PROJECT 写大纲')) return call('outline', 'write_file', { path: 'outline.md', content: '# 大纲' });
    if (!step && user.includes('F04_PROJECT 新项目')) return call('project', 'create_workspace', { name: 'F04 方屿' });
    return 'NO_REPLY';
  }
  if (!messages.some(message => messageText(message).includes('F02_PURCHASE'))) return undefined;
  if (step === 'new') {
    return call('dispatch', 'send_to_work_session', {
      session_id: messageText(last).match(/work_cd_[\w-]+/)?.[0],
      message: 'F02_PURCHASE 核对税率',
    });
  }
  if (step === 'list-work') {
    const { sessions } = JSON.parse(messageText(last)) as {
      sessions: { session_id: string; pending_questions: { request_id: string }[] }[];
    };
    const work = sessions.find(session => session.pending_questions.length);
    if (work) {
      return call('answer', 'answer_work_session_question', {
        session_id: work.session_id,
        request_id: work.pending_questions[0].request_id,
        answers: [{ selected_options: [0], text: '采用含税报价' }],
      });
    }
  }
  if (step === 'ask') {
    return call('write', 'write_file', { path: '采购复核.md', content: '# 采购复核\n\n采购报价含税，已复核。' });
  }
  if (step === 'write') {
    return call('report', 'report_to_controller', { message: 'F02_PURCHASE 报价核对完成', files: ['采购复核.md'] });
  }
  // 工作会话按 Goal 执行：交付后须自行结束 Goal，否则会继续下一轮。
  if (step === 'report') return call('goal', 'update_goal', { status: 'complete', summary: '报价核对完成' });
  if (step === 'roster') {
    const roster = JSON.parse(messageText(last)) as { assistant_id: string; name: string }[];
    const finance = roster.find(assistant => assistant.name === 'F02 财务');
    return call('send-peer', 'send_to_assistant', {
      assistant_id: finance?.assistant_id,
      message: 'F02_PURCHASE 请财务复核',
      files: [user.match(/Delivered file: [^\n]+? \(([^\n]+?)\)/)?.[1]],
    });
  }
  if (last?.role === 'tool') return 'NO_REPLY';

  if (user.includes('Internal message from a colleague')) {
    const envelope = user.split('\n').find(line => line.startsWith('{') && line.includes('"message_kind"'));
    if (!envelope) throw new Error('采购夹具未收到协作消息信封');
    const peer = JSON.parse(envelope) as {
      message_kind: string;
      message_id: string;
      from_assistant_id: string;
      files: { readable_path: string }[];
    };
    const files = peer.files.map(file => file.readable_path);
    if (peer.message_kind === 'request') {
      return call('peer-reply', 'send_to_assistant', {
        assistant_id: peer.from_assistant_id,
        reply_to: peer.message_id,
        message: 'F02_PURCHASE 财务已复核',
        files,
      });
    }
    return call('publish', 'publish_message', { parts: [{ type: 'text', text: '财务已复核含税报价，详见附件。' }, ...files.map(path => ({ type: 'file', path }))] });
  }
  if (user.includes('A work session is waiting')) return call('list-work', 'list_work_sessions', {});
  if (user.includes('Work session delivery') && user.includes('Delivered file:')) {
    return call('roster', 'list_assistants', {});
  }
  if (user.includes('F02_PURCHASE 核对税率')) {
    return call('ask', 'ask_user', {
      mode: 'wait',
      questions: [{ question: 'F02_PURCHASE 是否含税？', options: [{ label: '含税' }, { label: '未税' }] }],
    });
  }
  if (user.includes('F02_PURCHASE 整理报价')) return call('new', 'create_work_session', { title: 'F02 报价核对' });
  return 'NO_REPLY';
}
