import React from 'react';
import { Modal } from '@/components/ui/Modal';
import { NewCategoryForm, type CategoryPrefill, type NewCategoryData } from './NewCategoryForm';

interface NewCategoryModalProps {
    open: boolean;
    onClose: () => void;
    onSubmit: (data: NewCategoryData) => void;
    prefill?: CategoryPrefill;
    parentCategories?: Array<{ id: string; name: string; accountNumber?: string }>;
}

const FORM_SHELL =
    '[&>div]:w-full [&>div]:shadow-none [&_input]:text-base [&_select]:text-base [&_textarea]:text-base sm:[&_input]:text-sm sm:[&_select]:text-sm sm:[&_textarea]:text-sm';

const EMPTY_PARENTS: Array<{ id: string; name: string; accountNumber?: string }> = [];

export const NewCategoryModal: React.FC<NewCategoryModalProps> = ({
    open,
    onClose,
    onSubmit,
    prefill,
    parentCategories = EMPTY_PARENTS,
}) => (
    <Modal
        open={open}
        onClose={onClose}
        title="New Category"
        hideHeader
        mobile="fullscreen"
        size="sm"
        bodyClassName="p-0 pt-safe"
    >
        <div className={FORM_SHELL}>
            <NewCategoryForm
                parentCategories={parentCategories}
                onSubmit={onSubmit}
                onCancel={onClose}
                prefill={prefill}
            />
        </div>
    </Modal>
);

export default NewCategoryModal;
