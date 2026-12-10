//! 输入准入按容器容量计费；共享正文按分配身份去重，避免按每条源映射重复收费。
use super::*;
use crate::scene::text::{Span, Style};
use std::{borrow::Cow, collections::BTreeSet, mem::size_of};

#[derive(Default)]
struct Charge {
    bytes: usize,
    shared: BTreeSet<usize>,
}
impl Charge {
    fn add(&mut self, bytes: usize) {
        self.bytes = self.bytes.saturating_add(bytes);
    }
    fn vector<T>(&mut self, values: &Vec<T>) {
        self.add(values.capacity().saturating_mul(size_of::<T>()));
    }
    fn first<T: ?Sized>(&mut self, value: &Arc<T>) -> bool {
        self.shared.insert(Arc::as_ptr(value) as *const () as usize)
    }
    fn style(&mut self, style: &Style) {
        if !self.first(&style.groups) {
            return;
        }
        self.vector(&style.groups);
        for group in style.groups.iter() {
            self.add(group.capacity());
        }
    }
    fn line(&mut self, line: &Line<'static>) {
        self.vector::<Span<'static>>(&line.spans);
        self.style(&line.style);
        for span in &line.spans {
            self.add(match &span.content {
                Cow::Owned(text) => text.capacity(),
                Cow::Borrowed(text) => text.len(),
            });
            self.style(&span.style);
        }
        if let Some(source) = &line.source_map {
            self.vector(&source.ranges);
        }
        if let Some(source) = &line.raw_source
            && self.first(&source.text)
        {
            self.add(source.text.len());
        }
    }
    fn lines(&mut self, lines: &Arc<Vec<Line<'static>>>) {
        if !self.first(lines) {
            return;
        }
        self.vector(lines);
        for line in lines.iter() {
            self.line(line);
        }
    }
    fn block(&mut self, block: &NativeBlock) {
        self.lines(&block.lines);
        if let Some((style, _)) = &block.card {
            self.style(style);
        }
        if let Some(tool) = &block.tool {
            self.add(tool.call.capacity());
        }
        if let Some(table) = &block.table
            && self.first(table)
        {
            self.vector(&table.headings);
            self.vector(&table.rows);
            for row in &table.rows {
                self.vector(row);
            }
            for line in table.headings.iter().chain(table.rows.iter().flatten())
            {
                self.line(line);
            }
        }
        if self.first(&block.children) {
            self.vector(&block.children);
            for child in block.children.iter() {
                self.block(child);
            }
        }
    }
}

pub(super) fn payload_bytes(job: &Job) -> usize {
    let mut charge = Charge::default();
    charge.add(size_of::<Job>());
    charge.lines(&job.source);
    charge.vector(&job.blocks);
    for block in &job.blocks {
        charge.block(block);
    }
    if let Some(items) = &job.tasks {
        charge.vector(items);
        for item in items {
            charge.add(item.text.capacity());
            if let Some(lines) = &item.styled_lines {
                charge.vector(lines);
                for line in lines {
                    charge.line(line);
                }
            }
            charge.style(&item.style);
            if let Some(node) = &item.task_node
                && charge.first(node)
            {
                charge.add(size_of::<crate::task_graph::Node>());
                charge.add(node.details.capacity());
                charge.vector(&node.dependencies);
            }
        }
    }
    // 旧索引通过Arc借给任务，其内存继续由UI缓存所有者计费。
    // cache_charge用于隐藏缓存保留策略，包含展开估算，不能作为任务输入容量。
    charge.bytes
}

#[cfg(test)]
mod tests {
    use super::*;
    use composition_host::compute::ComputePool;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(4))]

        #[test]
        fn long_history_append_charges_new_input_without_shared_old_indexes(
            count in 10_000usize..10_500,
            columns in 128usize..160,
            width in 70u16..90,
        ) {
            const LIMIT: usize = 16 * 1024 * 1024;
            let mut source = (0..count).map(|row| {
                Line::raw(format!("{row:0columns$}"))
            }).collect::<Vec<_>>();
            let mut previous = wrapped::WrappedLines::default();
            previous.update(1, width, &source).unwrap();
            let previous = Arc::new(previous);
            // 复现隐藏缓存展开估算远超输入容量的长历史。
            prop_assert!(previous.cache_charge() * 2 > LIMIT);
            source.push(Line::raw(count.to_string()));
            let mut job = Job {
                key: (crate::framework::BufferId(1), width, 0),
                revision: 2,
                source: Arc::new(source),
                blocks: vec![],
                wrapped: Arc::default(),
                block_layout: Arc::default(),
                tasks: None,
            };
            let new_input_bytes = payload_bytes(&job);
            job.wrapped = previous.clone();
            prop_assert_eq!(payload_bytes(&job), new_input_bytes);
            prop_assert!(new_input_bytes < LIMIT);
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all().build().unwrap();
            let next = runtime.block_on(async {
                let pool = ComputePool::new(1, 1, 1, LIMIT).unwrap();
                pool.run(payload_bytes(&job), move || job.run())
                    .await.unwrap().unwrap()
            });
            prop_assert!(next.wrapped.current(2));
            prop_assert!(previous.current(1));
            prop_assert!(!Arc::ptr_eq(&previous, &next.wrapped));
        }

        #[test]
        fn genuinely_large_new_input_keeps_its_full_charge(
            excess in 1usize..4096,
            width in 8u16..80,
        ) {
            const LIMIT: usize = 16 * 1024 * 1024;
            let source = "x".repeat(LIMIT + excess);
            let job = Job {
                key: (crate::framework::BufferId(1), width, 0),
                revision: 1,
                source: Arc::new(vec![Line::raw(source)]),
                blocks: vec![],
                wrapped: Arc::default(),
                block_layout: Arc::default(),
                tasks: None,
            };
            prop_assert!(payload_bytes(&job) > LIMIT);
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all().build().unwrap();
            let rejected = runtime.block_on(async {
                let pool = ComputePool::new(1, 1, 1, LIMIT).unwrap();
                pool.run(payload_bytes(&job), move || job.run()).await
            });
            prop_assert!(matches!(rejected,
                Err(composition_compat::Error::PayloadTooLarge)));
        }
    }
}
